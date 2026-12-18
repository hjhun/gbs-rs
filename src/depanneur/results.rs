//! What depanneur does with a package once `build` returned: collect the
//! rpms into the local repository, keep the logs, and refresh the repository
//! metadata. Commands that need root go through [`Sudo`].
use super::buildcmd::{BuildInvocation, BuildOptions, Job};
use crate::log;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// Runs commands with root privileges (`sudo`), like depanneur's `my_system`.
pub trait Sudo: Send + Sync {
    /// Runs `sudo args...`; returns the exit status (non-zero on failure).
    fn run(&self, args: &[String]) -> i32;
    /// Like [`Sudo::run`] with the command's error output discarded.
    fn run_quiet(&self, args: &[String]) -> i32 {
        self.run(args)
    }
    /// Runs `sudo args...` and returns its standard output.
    fn output(&self, args: &[String]) -> String;
}

/// The real `sudo` found on `PATH`.
pub struct SystemSudo;

impl Sudo for SystemSudo {
    fn run(&self, args: &[String]) -> i32 {
        Command::new("sudo")
            .args(args)
            .status()
            .map_or(-1, |s| s.code().unwrap_or(-1))
    }
    fn run_quiet(&self, args: &[String]) -> i32 {
        Command::new("sudo")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_or(-1, |s| s.code().unwrap_or(-1))
    }
    fn output(&self, args: &[String]) -> String {
        Command::new("sudo")
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }
}

/// Repository index and results shared by the workers.
#[derive(Debug, Default)]
pub struct Shared {
    /// `name+arch` to the rpm files the local repository holds for it.
    pub rpmpaths: HashMap<String, Vec<String>>,
    pub srpmpaths: HashMap<String, Vec<String>>,
    /// Package to the log of its successful build.
    pub succeeded: BTreeMap<String, String>,
    /// Package to the log of its failed build (empty when there is none).
    pub errors: BTreeMap<String, String>,
    pub packages_built: bool,
    /// Per package wall-clock times, in the order the builds ended.
    pub timings: Vec<super::timing::PackageTiming>,
}

fn localrepo_arch(o: &BuildOptions) -> PathBuf {
    o.build_root
        .join(format!("local/repos/{}/{}", o.dist, o.arch))
}

#[must_use]
pub fn srpm_repo_path(o: &BuildOptions) -> PathBuf {
    localrepo_arch(o).join("SRPMS")
}

#[must_use]
pub fn success_logs_path(o: &BuildOptions) -> PathBuf {
    localrepo_arch(o).join("logs/success")
}

#[must_use]
pub fn fail_logs_path(o: &BuildOptions) -> PathBuf {
    localrepo_arch(o).join("logs/fail")
}

/// `get_pkg_info`: name, version, release and arch from an rpm path.
#[must_use]
pub fn pkg_info(path: &str) -> Option<(String, String, String, String)> {
    let path = path.strip_suffix('\n').unwrap_or(path);
    let file = path.rsplit_once('/')?.1;
    let stem = file.strip_suffix(".rpm")?;
    let (rest, arch) = stem.rsplit_once('.')?;
    if arch.is_empty() || !arch.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let (rest, release) = rest.rsplit_once('-')?;
    let (name, version) = rest.rsplit_once('-')?;
    if name.is_empty() || version.is_empty() || release.is_empty() {
        return None;
    }
    Some((name.into(), version.into(), release.into(), arch.into()))
}

/// `find DIR -type f -name "*.rpm"`, in directory order, symlinks not followed.
#[must_use]
pub fn find_rpms(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, shown: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = format!("{shown}/{name}");
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                walk(&e.path(), &p, out);
            } else if ft.is_file() && name.ends_with(".rpm") {
                out.push(p);
            }
        }
    }
    let shown = dir.to_string_lossy();
    let mut out = Vec::new();
    walk(dir, shown.trim_end_matches('/'), &mut out);
    out
}

/// Indexes the rpms already in the local repository (start of the build).
pub fn scan_local_repo(o: &BuildOptions, shared: &mut Shared) {
    for (dir, map) in [
        (o.rpm_repo_path(), &mut shared.rpmpaths),
        (srpm_repo_path(o), &mut shared.srpmpaths),
    ] {
        for pkg in find_rpms(&dir) {
            if let Some((name, _, _, arch)) = pkg_info(&pkg) {
                map.entry(format!("{name}{arch}")).or_default().push(pkg);
            }
        }
    }
}

/// `update_repo_with_rpms`: forget and delete older files of the same name.
///
/// depanneur lists build output with a trailing newline on each path and
/// only strips it afterwards, so the paths it records for new files carry
/// that newline and a later removal of them finds nothing. That is kept.
fn update_repo_with_rpms(map: &mut HashMap<String, Vec<String>>, pkgs: &[String]) {
    for pkg in pkgs {
        let Some((name, _, _, arch)) = pkg_info(pkg) else {
            continue;
        };
        let key = format!("{name}{arch}");
        if let Some(old) = map.get(&key) {
            for p in old {
                let path = Path::new(p);
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(path);
                } else {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        map.insert(key, vec![format!("{pkg}\n")]);
    }
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// The part of `build_package` after `build` ran: save config, collect rpms
/// or logs. `ret` is the exit status of `build`. Returns 0 on success.
#[must_use]
pub fn finish_package(
    o: &BuildOptions,
    job: &Job,
    inv: &BuildInvocation,
    ret: i32,
    sudo: &dyn Sudo,
    shared: &Mutex<Shared>,
) -> i32 {
    let w = |x: &str| x.to_string();
    if !o.noinit {
        let conf = format!("{}/{}.conf", o.dist_configs, o.dist);
        let dst = format!("{}/{}.conf", inv.scratch.display(), o.dist);
        let _ = sudo.run(&[w("/bin/cp"), conf, dst]);
    }
    let nvr = format!("{}-{}-{}", job.name, job.version, job.release);
    let logpath = s(&inv.logpath);
    if ret == 0 {
        let kvm = o.vm.kind == "kvm";
        let (rpmdir, srpmdir) = if kvm {
            (
                "/.build.packages/RPMS".to_string(),
                "/.build.packages/SRPMS".to_string(),
            )
        } else {
            let ask = |what: &str| {
                sudo.output(&[
                    w("chroot"),
                    s(&inv.scratch),
                    w("su"),
                    w("-c"),
                    format!("rpm --eval %{{{what}}} 2>/dev/null"),
                    w("-"),
                    w("abuild"),
                ])
                .trim_end_matches('\n')
                .to_string()
            };
            (ask("_rpmdir"), ask("_srcrpmdir"))
        };
        let dir = success_logs_path(o).join(&nvr);
        let _ = std::fs::create_dir_all(&dir);
        if Path::new(&logpath).exists() {
            let dst = dir.join("log.txt");
            let _ = sudo.run(&[w("/bin/mv"), logpath.clone(), s(&dst)]);
            if kvm {
                if let Some(d) = inv.logpath.parent() {
                    let _ = std::fs::remove_dir_all(d);
                }
            }
            shared
                .lock()
                .expect("shared state")
                .succeeded
                .insert(job.name.clone(), s(&dst));
        }
        {
            let mut g = shared.lock().expect("shared state");
            let scratch = s(&inv.scratch);
            let srpms = find_rpms(Path::new(&format!("{scratch}/{srpmdir}")));
            let srpm_repo = srpm_repo_path(o);
            if srpms.is_empty() {
                if o.skip_srcrpm {
                    remove_rpms_in(&srpm_repo);
                }
            } else {
                update_repo_with_rpms(&mut g.srpmpaths, &srpms);
                if !o.skip_srcrpm {
                    for f in &srpms {
                        let _ = sudo.run(&[w("ln"), f.clone(), s(&srpm_repo)]);
                    }
                }
            }
            let rpms = find_rpms(Path::new(&format!("{scratch}/{rpmdir}")));
            if !rpms.is_empty() {
                update_repo_with_rpms(&mut g.rpmpaths, &rpms);
                for f in &rpms {
                    let _ = sudo.run(&[w("ln"), f.clone(), s(&o.rpm_repo_path())]);
                }
            }
            g.packages_built = true;
        }
        log::info(&format!("finished building {}", job.name));
        0
    } else {
        let dir = fail_logs_path(o).join(&nvr);
        let _ = std::fs::create_dir_all(&dir);
        let mut g = shared.lock().expect("shared state");
        if Path::new(&logpath).is_file() {
            let dst = dir.join("log.txt");
            let _ = sudo.run(&[w("/bin/mv"), logpath.clone(), s(&dst)]);
            if o.vm.kind == "kvm" {
                if let Some(d) = inv.logpath.parent() {
                    let _ = std::fs::remove_dir_all(d);
                }
            }
            g.errors.insert(job.name.clone(), s(&dst));
            log::warning(&format!(
                "build failed, Leaving the logs in {}",
                dst.display()
            ));
        } else {
            g.errors.insert(job.name.clone(), String::new());
        }
        1
    }
}

/// `rm -rf DIR/*.rpm`.
fn remove_rpms_in(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "rpm") {
            let _ = std::fs::remove_dir_all(&p).or_else(|_| std::fs::remove_file(&p));
        }
    }
}
