//! Parallel download of the packages a build root needs.
//!
//! With `--rpmlist` gbs-rs knows every package URL before `build` starts,
//! but `init_buildsystem` downloads the missing ones one at a time. Here they
//! are fetched concurrently into the same cache `init_buildsystem` reads
//! (`<cache>/<md5 of the repository>/<file name>`), so it finds them there.
//! Each file is checked with `rpm -K` before it is put in place; anything
//! that fails is left for `init_buildsystem`, which downloads it as before.
//! `GBS_PREFETCH_JOBS` sets the number of connections (default 8, 0 = off).
use super::repomd::{md5_hex, Fetcher};
use crate::log;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

/// Default number of concurrent downloads.
pub const DEFAULT_JOBS: usize = 8;

/// One package to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub url: String,
    /// Where `init_buildsystem` looks for it.
    pub dest: PathBuf,
}

/// What a prefetch did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub fetched: usize,
    pub failed: usize,
    pub bytes: u64,
}

/// Number of connections from `GBS_PREFETCH_JOBS`.
#[must_use]
pub fn jobs() -> usize {
    std::env::var("GBS_PREFETCH_JOBS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_JOBS)
}

/// The packages of `list` (`--rpmlist` text) that are not in the cache yet.
///
/// Follows `getcachedir`: the first repository that is a prefix of the URL
/// names the cache directory. Packages of other repositories, non-rpm files
/// and files already present (also through a link) are left out.
#[must_use]
pub fn plan(list: &str, repos: &[&str], cache_dir: &Path) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for line in list.lines() {
        let Some((pkg, url)) = line.split_once(' ') else {
            continue;
        };
        if pkg.ends_with(':') || !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let Some(name) = url.rsplit('/').next().filter(|n| n.ends_with(".rpm")) else {
            continue;
        };
        let Some(repo) = repos.iter().find(|r| url.starts_with(**r)) else {
            continue;
        };
        let dest = cache_dir.join(md5_hex(repo)).join(name);
        // `test -s`: an empty file is downloaded again
        if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) || out.iter().any(|i| i.dest == dest)
        {
            continue;
        }
        out.push(Item {
            url: url.to_string(),
            dest,
        });
    }
    out
}

/// `list` with every remote package replaced by its file in the cache.
///
/// `/usr/bin/build` drops the repositories when it is given `--rpmlist`, so
/// `init_buildsystem` cannot map a URL to its cache directory: it would look
/// for (and download to) `/<file name>` on the host, as root, and reuse
/// whatever file of that name it finds there. With local paths it downloads
/// nothing. `None` when a package is not in the cache or its repository is
/// unknown; the caller then leaves the list to `init_buildsystem`.
#[must_use]
pub fn localize(list: &str, repos: &[&str], cache_dir: &Path) -> Option<String> {
    let mut out = String::with_capacity(list.len());
    for line in list.lines() {
        match line.split_once(' ') {
            Some((pkg, url))
                if !pkg.ends_with(':')
                    && (url.starts_with("http://") || url.starts_with("https://")) =>
            {
                let name = url.rsplit('/').next().filter(|n| !n.is_empty())?;
                let repo = repos.iter().find(|r| url.starts_with(**r))?;
                let file = cache_dir.join(md5_hex(repo)).join(name);
                if !std::fs::metadata(&file).is_ok_and(|m| m.len() > 0) {
                    return None;
                }
                out.push_str(&format!("{pkg} {}\n", file.display()));
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Some(out)
}

/// `rpm -K --nosignature`: header and payload digests are intact.
#[must_use]
pub fn rpm_check(file: &Path) -> bool {
    std::process::Command::new("rpm")
        .args(["-K", "--nosignature"])
        .arg(file)
        .output()
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("NOT OK"))
}

/// Downloads `items` with up to `jobs` at a time; failures are only counted.
pub fn fetch(
    items: &[Item],
    jobs: usize,
    fetcher: &(dyn Fetcher + Sync),
    check: &(dyn Fn(&Path) -> bool + Sync),
) -> Stats {
    let next = AtomicUsize::new(0);
    let (fetched, failed, bytes) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0));
    std::thread::scope(|s| {
        for worker in 0..jobs.clamp(1, items.len().max(1)) {
            let (next, fetched, failed, bytes) = (&next, &fetched, &failed, &bytes);
            s.spawn(move || loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(item) = items.get(i) else { break };
                match fetch_one(item, worker, fetcher, check) {
                    Ok(n) => {
                        fetched.fetch_add(1, Ordering::SeqCst);
                        bytes.fetch_add(n, Ordering::SeqCst);
                    }
                    Err(e) => {
                        log::debug(&format!("prefetch {}: {e}", item.url));
                        failed.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
        }
    });
    Stats {
        fetched: fetched.into_inner(),
        failed: failed.into_inner(),
        bytes: bytes.into_inner(),
    }
}

/// Like `downloadpkg`: into a private directory, check, then hard link into
/// place unless another build put the file there first.
fn fetch_one(
    item: &Item,
    worker: usize,
    fetcher: &(dyn Fetcher + Sync),
    check: &(dyn Fn(&Path) -> bool + Sync),
) -> Result<u64, String> {
    let dir = item.dest.parent().ok_or("no cache directory")?;
    let name = item.dest.file_name().ok_or("no file name")?;
    let tmp = dir.join(format!("tmp_gbs-rs_{}_{worker}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = (|| {
        fetcher.download(&tmp, &item.url)?;
        let file = tmp.join(name);
        let size = std::fs::metadata(&file).map_err(|e| e.to_string())?.len();
        if size == 0 || !check(&file) {
            return Err("rpm verify failed".to_string());
        }
        match std::fs::hard_link(&file, &item.dest) {
            Ok(()) => Ok(size),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(0),
            Err(e) => Err(e.to_string()),
        }
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// Prefetches the packages of `list` and logs what it did.
pub fn run(list: &str, repos: &[&str], cache_dir: &Path, fetcher: &(dyn Fetcher + Sync)) -> Stats {
    let jobs = jobs();
    if jobs == 0 {
        return Stats::default();
    }
    let items = plan(list, repos, cache_dir);
    if items.is_empty() {
        return Stats::default();
    }
    let started = Instant::now();
    let st = fetch(&items, jobs, fetcher, &rpm_check);
    log::info(&format!(
        "prefetched {} of {} packages ({:.1} MiB) in {} with {} connections{}",
        st.fetched,
        items.len(),
        st.bytes as f64 / 1_048_576.0,
        super::timing::fmt_duration(started.elapsed()),
        jobs.min(items.len()),
        if st.failed > 0 {
            format!(", {} left to build", st.failed)
        } else {
            String::new()
        }
    ));
    st
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const REPO: &str = "https://r.example/repo/";

    /// Serves `<url basename>` with the URL as content; URLs containing "bad" fail.
    struct Fake {
        active: AtomicUsize,
        peak: AtomicUsize,
        calls: Mutex<Vec<String>>,
    }
    impl Fake {
        fn new() -> Self {
            Fake {
                active: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                calls: Mutex::new(Vec::new()),
            }
        }
    }
    impl Fetcher for Fake {
        fn download(&self, dir: &Path, url: &str) -> Result<(), String> {
            let n = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(30));
            self.calls.lock().unwrap().push(url.to_string());
            self.active.fetch_sub(1, Ordering::SeqCst);
            if url.contains("missing") {
                return Err("not found".into());
            }
            std::fs::write(dir.join(url.rsplit('/').next().unwrap()), url)
                .map_err(|e| e.to_string())
        }
    }

    fn list(names: &[&str]) -> String {
        names
            .iter()
            .map(|n| format!("{n} {REPO}x86_64/{n}-1-1.x86_64.rpm\nrpmid: {n}:{n}-1-1 0-x86_64\n"))
            .collect()
    }

    #[test]
    fn plan_picks_missing_rpms_of_known_repositories_in_the_init_buildsystem_cache() {
        let d = tempfile::tempdir().unwrap();
        let cache = d.path().join(md5_hex(REPO));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("have-1-1.x86_64.rpm"), "x").unwrap();
        std::fs::write(cache.join("empty-1-1.x86_64.rpm"), "").unwrap();
        let mut text = list(&["have", "empty", "new"]);
        text.push_str("other https://elsewhere/a-1-1.x86_64.rpm\n");
        text.push_str("local /srv/rpms/b-1-1.x86_64.rpm\n");
        text.push_str("preinstall: a b c\n");
        let items = plan(&text, &[REPO], d.path());
        let names: Vec<String> = items
            .iter()
            .map(|i| i.dest.strip_prefix(d.path()).unwrap().display().to_string())
            .collect();
        let id = md5_hex(REPO);
        assert_eq!(
            names,
            [
                format!("{id}/empty-1-1.x86_64.rpm"),
                format!("{id}/new-1-1.x86_64.rpm")
            ]
        );
        assert_eq!(items[1].url, format!("{REPO}x86_64/new-1-1.x86_64.rpm"));
    }

    #[test]
    fn fetch_runs_downloads_concurrently_and_puts_checked_files_in_place() {
        let d = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..8).map(|i| format!("p{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let items = plan(&list(&refs), &[REPO], d.path());
        std::fs::create_dir_all(items[0].dest.parent().unwrap()).unwrap();
        let fake = Fake::new();
        let st = fetch(&items, 4, &fake, &|_| true);
        assert_eq!((st.fetched, st.failed), (8, 0));
        assert!(
            fake.peak.load(Ordering::SeqCst) > 1,
            "downloads ran one by one"
        );
        assert!(
            fake.peak.load(Ordering::SeqCst) <= 4,
            "more connections than jobs"
        );
        for i in &items {
            assert_eq!(std::fs::read_to_string(&i.dest).unwrap(), i.url);
        }
        // no private download directories are left behind
        let left: Vec<_> = std::fs::read_dir(items[0].dest.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("tmp_"))
            .collect();
        assert!(left.is_empty());
    }

    #[test]
    fn failed_downloads_and_failed_checks_leave_nothing_in_the_cache() {
        let d = tempfile::tempdir().unwrap();
        let items = plan(&list(&["missing", "corrupt", "good"]), &[REPO], d.path());
        std::fs::create_dir_all(items[0].dest.parent().unwrap()).unwrap();
        let st = fetch(&items, 2, &Fake::new(), &|f: &Path| {
            !f.to_string_lossy().contains("corrupt")
        });
        assert_eq!((st.fetched, st.failed), (1, 2));
        assert!(!items[0].dest.exists());
        assert!(!items[1].dest.exists());
        assert!(items[2].dest.exists());
    }

    #[test]
    fn localized_lists_name_cache_files_instead_of_urls() {
        let d = tempfile::tempdir().unwrap();
        let mut text = list(&["a", "b"]);
        text.push_str("preinstall: a b\nlocal /srv/rpms/l-1-1.x86_64.rpm\n");
        let cache = d.path().join(md5_hex(REPO));
        std::fs::create_dir_all(&cache).unwrap();
        for n in ["a", "b"] {
            std::fs::write(cache.join(format!("{n}-1-1.x86_64.rpm")), "x").unwrap();
        }
        let out = localize(&text, &[REPO], d.path()).expect("all cached");
        assert!(!out.contains("http"), "{out}");
        assert!(
            out.contains(&format!("a {}/a-1-1.x86_64.rpm\n", cache.display())),
            "{out}"
        );
        // tags, rpm ids and local packages are kept as they are
        assert!(out.contains("rpmid: a:a-1-1 0-x86_64\n"));
        assert!(out.contains("preinstall: a b\n"));
        assert!(out.contains("local /srv/rpms/l-1-1.x86_64.rpm\n"));
        // a package that is not cached, or of an unknown repository, gives up
        std::fs::remove_file(cache.join("b-1-1.x86_64.rpm")).unwrap();
        assert_eq!(localize(&text, &[REPO], d.path()), None);
        assert_eq!(localize(&list(&["a"]), &["https://other/"], d.path()), None);
    }

    #[test]
    fn a_file_another_build_put_in_place_first_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let items = plan(&list(&["race"]), &[REPO], d.path());
        std::fs::create_dir_all(items[0].dest.parent().unwrap()).unwrap();
        struct Racer;
        impl Fetcher for Racer {
            fn download(&self, dir: &Path, url: &str) -> Result<(), String> {
                let name = url.rsplit('/').next().unwrap();
                std::fs::write(dir.parent().unwrap().join(name), "theirs").unwrap();
                std::fs::write(dir.join(name), "ours").map_err(|e| e.to_string())
            }
        }
        let st = fetch(&items, 1, &Racer, &|_| true);
        assert_eq!((st.fetched, st.failed), (1, 0));
        assert_eq!(std::fs::read_to_string(&items[0].dest).unwrap(), "theirs");
    }
}
