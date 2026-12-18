//! Native package list for `build --rpmlist`.
//!
//! `init_buildsystem` builds the repository cache with several Perl tools and
//! expands the build requirements with `expanddeps` (together a few seconds
//! per build). Here the same cache is made in process from the repository
//! arguments `build` is given, the expansion is done natively and the result
//! is handed over with `--rpmlist`. Any doubt or error leaves the original
//! path in charge; `GBS_RPMLIST=0` turns it off.
use super::buildcmd::{BuildInvocation, BuildOptions};
use super::buildconf::read_config_dist;
use super::dirdeps::createdirdeps;
use super::expanddeps::{run, Options};
use super::repomd::{createrepomddeps, CurlFetcher, Fetcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

fn enabled() -> bool {
    std::env::var("GBS_RPMLIST").map_or(true, |v| v != "0" && v != "off")
}

fn arg<'a>(main: &'a [String], name: &str) -> Option<&'a str> {
    let i = main.iter().position(|a| a == name)?;
    main.get(i + 1).map(String::as_str)
}

fn eligible(o: &BuildOptions, inv: &BuildInvocation) -> bool {
    enabled()
        && !o.noinit
        && o.extra_packs.is_empty()
        && o.vm.kind.is_empty()
        && inv.pre.is_none()
        && !inv.not_ex
        && inv.srpm_filename.ends_with(".spec")
        && !inv.main.iter().any(|a| {
            matches!(
                a.as_str(),
                "--define"
                    | "--with"
                    | "--without"
                    | "--rpmlist"
                    | "--rpms"
                    | "--vm-type"
                    | "--no-init"
                    | "--list-state"
                    | "--prepare"
                    | "--kiwi-parameter"
            )
        })
}

/// Cache text of a remote repository, fetched once per run.
fn remote(repo: &str, cache_dir: &Path, fetcher: &dyn Fetcher) -> Result<String, String> {
    static MEMO: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let memo = MEMO.get_or_init(Mutex::default);
    if let Some(t) = memo.lock().ok().and_then(|m| m.get(repo).cloned()) {
        return Ok(t);
    }
    let t = createrepomddeps(repo, cache_dir, fetcher)?;
    if let Ok(mut m) = memo.lock() {
        m.insert(repo.to_string(), t.clone());
    }
    Ok(t)
}

/// The merged cache `create_cache_file` writes for the `--repository` arguments.
fn cache_text(repos: &[&str], cache_dir: &Path, fetcher: &dyn Fetcher) -> Result<String, String> {
    let mut out = String::new();
    for repo in repos {
        let text = if repo.contains("://") {
            if !repo.starts_with("http://") && !repo.starts_with("https://") {
                return Err(format!("{repo}: not a repository this handles"));
            }
            remote(repo, cache_dir, fetcher)?
        } else if repo.starts_with('/') && Path::new(repo).is_dir() {
            if Path::new(repo).join("repodata/repomd.xml").exists()
                || Path::new(repo).join("suse/setup/descr").exists()
            {
                return Err(format!("{repo}: not a plain rpm directory"));
            }
            createdirdeps(repo)?
        } else {
            return Err(format!("{repo}: not a repository this handles"));
        };
        out.push_str(&text);
        out.push_str("D:\n");
    }
    Ok(out)
}

/// Writes the package list for this build; `None` when the original has to do it.
#[must_use]
pub fn prepare(o: &BuildOptions, inv: &BuildInvocation, thread: usize) -> Option<PathBuf> {
    prepare_with(o, inv, thread, &CurlFetcher)
}

fn prepare_with(
    o: &BuildOptions,
    inv: &BuildInvocation,
    thread: usize,
    fetcher: &(dyn Fetcher + Sync),
) -> Option<PathBuf> {
    if !eligible(o, inv) {
        return None;
    }
    let dist = arg(&inv.main, "--dist")?;
    let archpath = arg(&inv.main, "--arch")?;
    let mut repos: Vec<&str> = Vec::new();
    let mut it = inv.main.iter();
    while let Some(a) = it.next() {
        if a == "--repository" {
            repos.push(it.next()?);
        }
    }
    let cfg = read_config_dist(
        Some(dist),
        Some(archpath),
        Some("/usr/lib/build/configs"),
        &crate::util::hostarch(),
    )
    .ok()?;
    if cfg.flags.contains_key("expandflags:preinstallexpand") || cfg.buildengine.is_some() {
        return None;
    }
    let cache_dir = o.build_root.join("local/cache");
    let cache = cache_text(&repos, &cache_dir, fetcher).ok()?;
    let archs: Vec<String> = archpath.split(':').map(str::to_string).collect();
    let list = run(
        &cache,
        &Options {
            cfg: &cfg,
            archs: &archs,
            dist,
            spec: Path::new(&inv.srpm_filename),
            use_higher_deps: o.use_higher_deps,
        },
    )
    .ok()?;
    // `build` drops the repositories with --rpmlist, so every remote package
    // must already be in the cache and named by its path (see prefetch::localize)
    if super::prefetch::jobs() == 0 {
        return None;
    }
    let st = super::prefetch::run(&list, &repos, &cache_dir, fetcher);
    if st.failed > 0 {
        crate::log::info(
            "not all build requirements could be downloaded, init_buildsystem resolves them",
        );
        return None;
    }
    let list = super::prefetch::localize(&list, &repos, &cache_dir)?;
    let dir = cache_dir.join(".gbs-rs-init");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("rpmlist.{}.{thread}", o.arch));
    std::fs::write(&path, &list).ok()?;
    Some(path)
}

/// Adds `--rpmlist FILE` after `--jobs N`.
pub fn apply(inv: &mut BuildInvocation, list: &Path) {
    if let Some(i) = inv.main.iter().position(|a| a == "--jobs") {
        let at = (i + 2).min(inv.main.len());
        inv.main.insert(at, list.display().to_string());
        inv.main.insert(at, "--rpmlist".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Never;
    impl Fetcher for Never {
        fn download(&self, _: &Path, _: &str) -> Result<(), String> {
            Err("offline".into())
        }
    }

    #[test]
    fn unsupported_repositories_leave_the_work_to_the_original() {
        let d = tempfile::tempdir().unwrap();
        for r in ["ftp://x/y", "relative/dir", "/does/not/exist"] {
            assert!(cache_text(&[r], d.path(), &Never).is_err(), "{r}");
        }
        // a repomd directory is not read by the plain-directory path
        let repo = d.path().join("md");
        std::fs::create_dir_all(repo.join("repodata")).unwrap();
        std::fs::write(repo.join("repodata/repomd.xml"), "x").unwrap();
        assert!(cache_text(&[repo.to_str().unwrap()], d.path(), &Never).is_err());
        // an unreachable remote repository fails instead of giving a partial list
        assert!(cache_text(&["https://r.example/x/"], d.path(), &Never).is_err());
    }

    #[test]
    fn an_empty_plain_directory_is_a_valid_empty_repository() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("rpms");
        std::fs::create_dir_all(&repo).unwrap();
        let t = cache_text(&[repo.to_str().unwrap()], d.path(), &Never).unwrap();
        assert_eq!(t, "D:\n");
    }

    #[test]
    fn rpmlist_is_inserted_after_the_job_count() {
        let mut inv = BuildInvocation {
            pre: None,
            main: ["/usr/bin/build", "--jobs", "4", "--repository", "r"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            quiet: false,
            logpath: PathBuf::new(),
            scratch: PathBuf::new(),
            not_ex: false,
            srpm_filename: "p.spec".into(),
        };
        apply(&mut inv, Path::new("/l"));
        assert_eq!(
            &inv.main[1..6],
            ["--jobs", "4", "--rpmlist", "/l", "--repository"]
        );
    }
}
