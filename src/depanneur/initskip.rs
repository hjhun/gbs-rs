//! Skipping the build root initialisation when nothing it depends on changed.
//!
//! `build` runs `init_buildsystem` for every package: it expands the build
//! requirements again (Perl), orders and compares the installed packages with
//! the wanted ones. On a root that was initialised for the same inputs this is
//! pure overhead (about 8 of 57 seconds in a measured rebuild of one package).
//!
//! After an initialisation that reached its end, a fingerprint of everything
//! the initialisation reads is stored next to the build root. The next build
//! of the same package passes `--no-init` only if the fingerprint still
//! matches and the root itself was not touched in between; anything unusual
//! (clean, incremental, vm, extra packages, unreachable repositories, ...)
//! runs the initialisation as before. `GBS_INIT_SKIP=0` turns it off.
use super::buildcmd::{BuildInvocation, BuildOptions, Job};
use super::repomd::{md5_hex, CurlFetcher, Fetcher};
use crate::log;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const VERSION: &str = "gbs-rs-init-skip-1";
/// Printed by `init_buildsystem` when the build root is ready.
const DONE_MARKER: &str = "now finalizing build dir";

/// What to do for one build.
pub struct Plan {
    /// Pass `--no-init`.
    pub skip: bool,
    state: Option<State>,
}

struct State {
    fingerprint: String,
    store: PathBuf,
    scratch: PathBuf,
}

fn enabled() -> bool {
    std::env::var("GBS_INIT_SKIP").map_or(true, |v| v != "0" && v != "off")
}

fn eligible(o: &BuildOptions, inv: &BuildInvocation) -> bool {
    enabled()
        && !o.noinit
        && !o.clean
        && !o.cleanonce
        && !o.incremental
        && !o.keep_packs
        && !o.use_higher_deps
        && o.extra_packs.is_empty()
        && o.vm.kind.is_empty()
        && o.failures_to_rebuild.is_empty()
        && !inv.not_ex
        && inv.pre.is_none()
        && !inv.main.iter().any(|a| a == "--clean" || a == "--no-init")
}

/// The `name` of `name-version-release.arch.rpm`.
fn rpm_name(file: &str) -> Option<&str> {
    let base = file.strip_suffix(".rpm")?;
    let (rest, _arch) = base.rsplit_once('.')?;
    let (rest, _rel) = rest.rsplit_once('-')?;
    let (name, _ver) = rest.rsplit_once('-')?;
    Some(name)
}

/// Names of the packages the build of `job` itself produces.
fn own_names(job: &Job) -> Vec<String> {
    let mut v: Vec<String> = job.subpacks.clone();
    v.push(job.name.clone());
    // rpmbuild also derives a -debuginfo/-debugsource package for each of them
    let derived: Vec<String> = v
        .iter()
        .flat_map(|n| [format!("{n}-debuginfo"), format!("{n}-debugsource")])
        .collect();
    v.extend(derived);
    v
}

/// `path size mtime` lines of the packages below `dir` that the build does not make itself.
fn listing(dir: &Path, own: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(p);
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            // repodata/ is rewritten after every build; only packages matter
            match rpm_name(&name) {
                Some(n) if !own.iter().any(|o| o == n) => {}
                _ => continue,
            }
            out.push(format!(
                "{} {} {}.{}",
                p.strip_prefix(dir).unwrap_or(&p).display(),
                m.len(),
                m.mtime(),
                m.mtime_nsec()
            ));
        }
    }
    out.sort();
    out
}

fn is_remote(url: &str) -> bool {
    ["http://", "https://", "ftp://", "ftps://"]
        .iter()
        .any(|p| url.starts_with(p))
}

fn fingerprint(
    o: &BuildOptions,
    job: &Job,
    inv: &BuildInvocation,
    fetcher: &dyn Fetcher,
) -> Option<String> {
    let mut parts: Vec<String> = vec![VERSION.into(), inv.main.join("\0")];
    parts.push(String::from_utf8_lossy(&std::fs::read(&inv.srpm_filename).ok()?).into_owned());
    let conf = format!("{}/{}.conf", o.dist_configs, o.dist);
    parts.push(String::from_utf8_lossy(&std::fs::read(conf).ok()?).into_owned());
    let own = own_names(job);
    let mut it = inv.main.iter();
    while let Some(a) = it.next() {
        if a != "--repository" {
            continue;
        }
        let repo = it.next()?;
        if is_remote(repo) {
            let tmp = tempfile::tempdir().ok()?;
            fetcher
                .download(
                    tmp.path(),
                    &format!("{}/repodata/repomd.xml", repo.trim_end_matches('/')),
                )
                .ok()?;
            let md = std::fs::read(tmp.path().join("repomd.xml")).ok()?;
            parts.push(format!("{repo} {}", md5_hex(&String::from_utf8_lossy(&md))));
        } else {
            parts.push(format!(
                "{repo}\n{}",
                listing(Path::new(repo), &own).join("\n")
            ));
        }
    }
    if std::env::var_os("GBS_INIT_SKIP_DEBUG").is_some() {
        for p in &parts {
            eprintln!(
                "init-skip part {} {}",
                md5_hex(p),
                p.lines().next().unwrap_or("")
            );
        }
    }
    Some(md5_hex(&parts.join("\n--\n")))
}

fn root_state(scratch: &Path) -> Option<String> {
    let dir = std::fs::metadata(scratch).ok()?;
    let cache = std::fs::metadata(scratch.join(".guessed_dist")).ok()?;
    Some(format!(
        "{} {}.{}",
        dir.ino(),
        cache.mtime(),
        cache.mtime_nsec()
    ))
}

/// Decides for one build; never fails (any doubt means "initialise").
#[must_use]
pub fn plan(o: &BuildOptions, job: &Job, inv: &BuildInvocation, thread: usize) -> Plan {
    plan_with(o, job, inv, thread, &CurlFetcher)
}

fn plan_with(
    o: &BuildOptions,
    job: &Job,
    inv: &BuildInvocation,
    thread: usize,
    fetcher: &dyn Fetcher,
) -> Plan {
    let none = Plan {
        skip: false,
        state: None,
    };
    // a missing scratch directory (a new root) still gets a fingerprint, so
    // the build that creates it records its initialisation for the next one
    if !eligible(o, inv) {
        return none;
    }
    let store_dir = o.build_root.join("local/cache/.gbs-rs-init");
    if std::fs::create_dir_all(&store_dir).is_err() {
        return none;
    }
    let store = store_dir.join(format!("scratch.{}.{thread}.fp", o.arch));
    let Some(fp) = fingerprint(o, job, inv, fetcher) else {
        let _ = std::fs::remove_file(&store);
        return none;
    };
    let wanted = root_state(&inv.scratch).map(|r| format!("{fp}\n{r}\n"));
    let skip = wanted.is_some()
        && std::fs::read_to_string(&store).ok() == wanted
        && std::fs::metadata(inv.scratch.join(".build")).is_ok();
    if !skip {
        // a root that is about to be initialised again is not trusted until it is done
        let _ = std::fs::remove_file(&store);
    }
    Plan {
        skip,
        state: Some(State {
            fingerprint: fp,
            store,
            scratch: inv.scratch.clone(),
        }),
    }
}

impl Plan {
    /// Adds `--no-init` after `--jobs N` (where depanneur puts it).
    pub fn apply(&self, inv: &mut BuildInvocation) {
        if !self.skip {
            return;
        }
        if let Some(i) = inv.main.iter().position(|a| a == "--jobs") {
            inv.main
                .insert((i + 2).min(inv.main.len()), "--no-init".into());
            log::info("build root is up to date, skipping its initialization");
        }
    }

    /// Stores the fingerprint once the initialisation reached its end.
    pub fn record(&self, inv: &BuildInvocation) {
        let Some(s) = &self.state else { return };
        if self.skip {
            return;
        }
        let done = std::fs::read(&inv.logpath)
            .is_ok_and(|b| String::from_utf8_lossy(&b).contains(DONE_MARKER));
        let Some(root) = root_state(&s.scratch) else {
            return;
        };
        if done {
            let _ = std::fs::write(&s.store, format!("{}\n{root}\n", s.fingerprint));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_of_rpm_files() {
        assert_eq!(
            rpm_name("tizen-theme-manager-1.2.9-1.x86_64.rpm"),
            Some("tizen-theme-manager")
        );
        assert_eq!(rpm_name("a-b-devel-0.1-3.1.noarch.rpm"), Some("a-b-devel"));
        assert_eq!(rpm_name("junk.txt"), None);
    }

    #[test]
    fn listing_ignores_the_packages_of_the_build_itself() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("repodata")).unwrap();
        std::fs::write(d.path().join("repodata/repomd.xml"), "m").unwrap();
        for f in [
            "x-1-1.x86_64.rpm",
            "x-devel-1-1.x86_64.rpm",
            "x-debuginfo-1-1.x86_64.rpm",
            "y-1-1.x86_64.rpm",
            "xy-1-1.x86_64.rpm",
            "x-devel-debuginfo-1-1.x86_64.rpm",
        ] {
            std::fs::write(d.path().join(f), "r").unwrap();
        }
        let job = Job {
            name: "x".into(),
            subpacks: vec!["x-devel".into()],
            ..Job::default()
        };
        let l = listing(d.path(), &own_names(&job));
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[0].starts_with("xy-1-1") && l[1].starts_with("y-1-1"),
            "{l:?}"
        );
    }

    struct Static(&'static str);
    impl Fetcher for Static {
        fn download(&self, dir: &Path, url: &str) -> Result<(), String> {
            let name = url.rsplit('/').next().unwrap_or("");
            std::fs::write(dir.join(name), self.0).map_err(|e| e.to_string())
        }
    }

    fn setup(root: &Path) -> (BuildOptions, Job, BuildInvocation) {
        let o = BuildOptions {
            arch: "x86_64".into(),
            dist: "d".into(),
            dist_configs: root.join("conf").display().to_string(),
            build_root: root.join("br"),
            ..BuildOptions::default()
        };
        std::fs::create_dir_all(root.join("conf")).unwrap();
        std::fs::write(root.join("conf/d.conf"), "Macros:\n").unwrap();
        std::fs::write(root.join("p.spec"), "Name: p\n").unwrap();
        let scratch = root.join("br/local/BUILD-ROOTS/scratch.x86_64.0");
        std::fs::create_dir_all(scratch.join(".build")).unwrap();
        std::fs::write(scratch.join(".guessed_dist"), "c").unwrap();
        let inv = BuildInvocation {
            pre: None,
            main: [
                "/usr/bin/build",
                "--jobs",
                "4",
                "--repository",
                "https://r.example/x/",
                "p.spec",
            ]
            .iter()
            .map(ToString::to_string)
            .collect(),
            quiet: false,
            logpath: scratch.join(".build.log"),
            scratch,
            not_ex: false,
            srpm_filename: root.join("p.spec").display().to_string(),
        };
        (
            o,
            Job {
                name: "p".into(),
                ..Job::default()
            },
            inv,
        )
    }

    #[test]
    fn skips_only_after_a_finished_initialisation_with_unchanged_inputs() {
        let d = tempfile::tempdir().unwrap();
        let (o, job, inv) = setup(d.path());
        let f = Static("<repomd/>");
        // first build: no record, runs the initialisation
        let p = plan_with(&o, &job, &inv, 0, &f);
        assert!(!p.skip);
        // the initialisation did not reach its end: nothing is recorded
        p.record(&inv);
        assert!(!plan_with(&o, &job, &inv, 0, &f).skip);
        // it did
        std::fs::write(&inv.logpath, "x\nnow finalizing build dir...\n").unwrap();
        p.record(&inv);
        let again = plan_with(&o, &job, &inv, 0, &f);
        assert!(again.skip);
        let mut inv2 = inv.clone();
        again.apply(&mut inv2);
        assert_eq!(
            &inv2.main[1..5],
            ["--jobs", "4", "--no-init", "--repository"]
        );
        // changed repository metadata, spec or root: initialise again
        assert!(!plan_with(&o, &job, &inv, 0, &Static("<repomd rev='2'/>")).skip);
        std::fs::write(d.path().join("p.spec"), "Name: p\nBuildRequires: z\n").unwrap();
        assert!(!plan_with(&o, &job, &inv, 0, &f).skip);
    }

    #[test]
    fn the_first_build_on_a_fresh_root_records_its_initialisation() {
        let d = tempfile::tempdir().unwrap();
        let (o, job, inv) = setup(d.path());
        let f = Static("<repomd/>");
        // a new build root: build creates the scratch directory itself
        std::fs::remove_dir_all(&inv.scratch).unwrap();
        let p = plan_with(&o, &job, &inv, 0, &f);
        assert!(!p.skip);
        std::fs::create_dir_all(inv.scratch.join(".build")).unwrap();
        std::fs::write(inv.scratch.join(".guessed_dist"), "c").unwrap();
        std::fs::write(&inv.logpath, "now finalizing build dir...\n").unwrap();
        p.record(&inv);
        assert!(plan_with(&o, &job, &inv, 0, &f).skip, "second build");
    }

    #[test]
    fn a_touched_root_or_an_unreachable_repository_is_not_trusted() {
        let d = tempfile::tempdir().unwrap();
        let (o, job, inv) = setup(d.path());
        let f = Static("<repomd/>");
        std::fs::write(&inv.logpath, "now finalizing build dir...\n").unwrap();
        plan_with(&o, &job, &inv, 0, &f).record(&inv);
        assert!(plan_with(&o, &job, &inv, 0, &f).skip);
        // somebody initialised the root again
        std::fs::remove_file(inv.scratch.join(".guessed_dist")).unwrap();
        std::fs::write(inv.scratch.join(".guessed_dist"), "other").unwrap();
        let m = std::fs::metadata(inv.scratch.join(".guessed_dist")).unwrap();
        let _ = m;
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(inv.scratch.join(".guessed_dist"), "again").unwrap();
        // (the mtime changed with the rewrite)
        assert!(!plan_with(&o, &job, &inv, 0, &f).skip, "touched root");
        struct Down;
        impl Fetcher for Down {
            fn download(&self, _: &Path, _: &str) -> Result<(), String> {
                Err("offline".into())
            }
        }
        assert!(!plan_with(&o, &job, &inv, 0, &Down).skip);
    }

    #[test]
    fn options_that_shape_the_root_disable_the_shortcut() {
        let d = tempfile::tempdir().unwrap();
        let (o, _, inv) = setup(d.path());
        assert!(eligible(&o, &inv));
        for f in [
            |o: &mut BuildOptions| o.clean = true,
            |o: &mut BuildOptions| o.incremental = true,
            |o: &mut BuildOptions| o.extra_packs = "x".into(),
            |o: &mut BuildOptions| o.keep_packs = true,
        ] {
            let mut o2 = o.clone();
            f(&mut o2);
            assert!(!eligible(&o2, &inv));
        }
    }
}
