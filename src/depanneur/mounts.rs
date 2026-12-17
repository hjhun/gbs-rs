//! Mount handling around a build: checks before it starts, cleanup after
//! each package, and the bind mounts of incremental and not-export builds.
use super::buildcmd::{BuildOptions, Job};
use super::results::Sudo;
use crate::log;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `get_source_base_name`: the source archive name without its extension.
#[must_use]
pub fn source_base_name(name: &str) -> String {
    let split: Vec<&str> = name.split('.').collect();
    if split.len() <= 1 {
        return name.to_string();
    }
    let last = split[split.len() - 1];
    let archive_formats = ["tar", "zip"];
    let join = |n: usize| split[..n].join(".");
    if ["tgz", "tbz2", "tlz", "txz"].contains(&last) || archive_formats.contains(&last) {
        return join(split.len() - 1);
    }
    let mut base = name.to_string();
    if ["gz", "bz2", "lzma", "xz"].contains(&last) {
        base = join(split.len() - 1);
        if split.len() > 2 && archive_formats.contains(&split[split.len() - 2]) {
            base = join(split.len() - 2);
        }
    }
    base
}

/// The build directory inside the build root for `job`.
#[must_use]
pub fn builddir(scratch: &Path, job: &Job, not_ex: bool) -> PathBuf {
    let leaf = if not_ex {
        source_base_name(job.source.as_deref().unwrap_or(""))
    } else {
        format!("{}-{}", job.name, job.version)
    };
    scratch.join("home/abuild/rpmbuild/BUILD").join(leaf)
}

/// The stand-in source archive path of a package (`source_tar`), if it has a source.
#[must_use]
pub fn source_tar(o: &BuildOptions, job: &Job) -> Option<String> {
    job.source
        .as_ref()
        .map(|s| format!("{}/{}/{s}", job.project_base_path, o.packaging_dir))
}

fn w(s: &str) -> String {
    s.to_string()
}

fn sh(cmd: &str) -> i32 {
    Command::new("sh")
        .args(["-c", cmd])
        .status()
        .map_or(-1, |s| s.code().unwrap_or(-1))
}

fn mkdir_p(sudo: &dyn Sudo, dir: &Path) {
    let _ = sudo.run(&[w("/bin/mkdir"), w("-p"), dir.display().to_string()]);
}

fn bind_mount(sudo: &dyn Sudo, from: &str, to: &Path) {
    let _ = sudo.run(&[
        w("/bin/mount"),
        w("-o"),
        w("bind"),
        from.to_string(),
        to.display().to_string(),
    ]);
}

/// Fake source archive: depanneur tars an empty temporary directory so the
/// spec's `Source0` exists inside the source tree.
fn fake_source_tar(source_tar: &str) {
    if source_tar.is_empty() {
        return;
    }
    if let Ok(tmp) = tempfile::tempdir() {
        let dir = tmp.path().display().to_string();
        let _ = sh(&format!("tar -zcf '{source_tar}' '{dir}'"));
    }
}

/// Mounts the source tree for an incremental build.
pub fn mount_incremental(o: &BuildOptions, job: &Job, scratch: &Path, sudo: &dyn Sudo) {
    let dir = builddir(scratch, job, false);
    if !dir.exists() {
        mkdir_p(sudo, &dir);
    }
    bind_mount(sudo, &job.project_base_path, &dir);
    fake_source_tar(&source_tar(o, job).unwrap_or_default());
}

/// Mounts the source tree for a build that does not export its sources.
pub fn mount_not_export(o: &BuildOptions, job: &Job, scratch: &Path, sudo: &dyn Sudo) {
    let dir = builddir(scratch, job, true);
    if dir.is_dir() {
        let _ = sh(&format!("rm -rf '{}'", dir.display()));
    }
    let other = scratch.join("home/abuild/rpmbuild/OTHER/");
    if !other.is_dir() {
        mkdir_p(sudo, &other);
    }
    mkdir_p(sudo, &dir);
    bind_mount(sudo, &job.project_base_path, &dir);
    let spec_dir = Path::new(&job.filename)
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let _ = sh(&format!("cp -a {spec_dir}/* {}/", job.project_base_path));
    fake_source_tar(&source_tar(o, job).unwrap_or_default());
}

/// Removes the stand-in archive and unmounts the build directory.
pub fn unmount_source(o: &BuildOptions, job: &Job, dir: &Path, sudo: &dyn Sudo, prompt: &dyn Fn()) {
    if let Some(t) = source_tar(o, job) {
        let _ = sh(&format!("rm -f '{t}'"));
    }
    safe_umount(sudo, &dir.display().to_string(), prompt);
}

/// `safe_umount`: lazy unmount, and on failure wait for the user (who is
/// told what is wrong) before forcing it.
pub fn safe_umount(sudo: &dyn Sudo, device: &str, prompt: &dyn Fn()) {
    if sudo.run(&[w("/bin/umount"), w("-l"), device.to_string()]) == 0 {
        return;
    }
    log::warning(&format!(
        "!!!! umount device {device} failed. It may cause files lost in some cases. Please stop the process which is using this device and press any key to umount again !!!!"
    ));
    prompt();
    if sudo.run(&[w("/bin/umount"), w("-l"), w("-f"), device.to_string()]) != 0 {
        log::warning(
            "!!!! IMPORTANT: umount failed again, please backup your source code and try to umount manually !!!!",
        );
    }
}

/// `cleanup_build_root_mounts`: unmounts what `init_buildsystem` may have
/// left in the build root of `thread`.
pub fn cleanup_build_root_mounts(
    o: &BuildOptions,
    thread: usize,
    in_container: bool,
    sudo: &dyn Sudo,
) {
    let scratch = PathBuf::from(format!("{}.{thread}", o.scratch_dir().display()));
    if in_container {
        for f in [
            "null",
            "zero",
            "full",
            "random",
            "urandom",
            "tty",
            "ptmx",
            "loop-control",
            "loop0",
            "loop1",
            "loop2",
            "loop3",
        ] {
            let dev = scratch.join("dev").join(f);
            if !dev.exists() || dev.is_symlink() {
                continue;
            }
            let d = dev.display().to_string();
            let _ = sudo.run_quiet(&[w("/bin/umount"), w("-l"), d.clone()]);
            let _ = sudo.run_quiet(&[w("/bin/rm"), w("-f"), d]);
        }
    }
    for mp in [
        "proc/sys/fs/binfmt_misc",
        "proc",
        "sys",
        "dev/pts",
        "dev/shm",
        "mnt",
    ] {
        let path = scratch.join(mp);
        if path.exists() {
            let _ = sudo.run_quiet(&[
                w("/bin/umount"),
                w("-l"),
                w("-f"),
                path.display().to_string(),
            ]);
        }
    }
}

/// `/.dockerenv` or `/run/.containerenv` exists.
#[must_use]
pub fn in_container() -> bool {
    Path::new("/run/.containerenv").exists() || Path::new("/.dockerenv").exists()
}

/// `mount_source_check`: refuses to start when something is mounted below a
/// build root. `mountinfo` is the content of `/proc/self/mountinfo`.
///
/// # Errors
/// Lists the mounted directories.
pub fn mount_source_check(build_root: &str, mountinfo: &str) -> Result<(), String> {
    let root = build_root.trim_end_matches('/');
    let re = regex::Regex::new(root)
        .unwrap_or_else(|_| regex::Regex::new(&regex::escape(root)).expect("regex"));
    let list: Vec<String> = mountinfo
        .lines()
        .filter(|l| re.is_match(l))
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some(format!("{} ==> {}", f.get(3)?, f.get(4)?))
        })
        .collect();
    if list.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "there're mounted directories to build root. Please unmount them manually to avoid being deleted unexpectly:\n\t{}",
            list.join("\n\t")
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    type FailFn = Box<dyn Fn(&[String], usize) -> bool + Send + Sync>;

    /// A `sudo` that records calls and fails the ones `fail` selects.
    pub struct Recorder {
        pub log: Mutex<Vec<Vec<String>>>,
        pub fail: FailFn,
    }

    impl Recorder {
        pub fn new(fail: impl Fn(&[String], usize) -> bool + Send + Sync + 'static) -> Self {
            Self {
                log: Mutex::new(Vec::new()),
                fail: Box::new(fail),
            }
        }
        pub fn calls(&self) -> Vec<String> {
            self.log
                .lock()
                .expect("log")
                .iter()
                .map(|c| c.join(" "))
                .collect()
        }
    }

    impl Sudo for Recorder {
        fn run(&self, args: &[String]) -> i32 {
            let mut g = self.log.lock().expect("log");
            let n = g.len();
            g.push(args.to_vec());
            i32::from((self.fail)(args, n))
        }
        fn output(&self, args: &[String]) -> String {
            self.log.lock().expect("log").push(args.to_vec());
            String::new()
        }
    }

    #[test]
    fn archive_names_lose_their_extensions() {
        for (name, base) in [
            ("foo-1.tar.gz", "foo-1"),
            ("foo-1.tgz", "foo-1"),
            ("foo-1.tar.xz", "foo-1"),
            ("foo-1.zip", "foo-1"),
            ("foo-1.txz", "foo-1"),
            ("foo-1.bz2", "foo-1"),
            ("foo", "foo"),
            ("foo-1.0.rpm", "foo-1.0.rpm"),
        ] {
            assert_eq!(source_base_name(name), base, "{name}");
        }
    }

    #[test]
    fn a_failed_unmount_waits_for_the_user_and_forces() {
        let sudo = Recorder::new(|a, _| a.len() == 3);
        let prompts = std::sync::atomic::AtomicUsize::new(0);
        safe_umount(&sudo, "/x/dir", &|| {
            prompts.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            sudo.calls(),
            vec!["/bin/umount -l /x/dir", "/bin/umount -l -f /x/dir"]
        );
        assert_eq!(prompts.load(Ordering::SeqCst), 1);
        // a clean unmount asks nothing
        let ok = Recorder::new(|_, _| false);
        safe_umount(&ok, "/x/dir", &|| panic!("must not prompt"));
        assert_eq!(ok.calls().len(), 1);
    }

    use std::sync::atomic::Ordering;

    #[test]
    fn cleanup_unmounts_only_what_exists() {
        let t = tempfile::tempdir().expect("tmp");
        let o = BuildOptions {
            arch: "x86_64".into(),
            build_root: t.path().to_path_buf(),
            ..BuildOptions::default()
        };
        let scratch = format!("{}.3", o.scratch_dir().display());
        for d in ["proc", "dev/pts", "mnt", "usr"] {
            std::fs::create_dir_all(format!("{scratch}/{d}")).expect("mkdir");
        }
        std::fs::write(format!("{scratch}/dev/null"), b"").expect("file");
        let sudo = Recorder::new(|_, _| false);
        cleanup_build_root_mounts(&o, 3, false, &sudo);
        let calls = sudo.calls();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls.iter().all(|c| c.starts_with("/bin/umount -l -f ")));
        // in a container the device nodes go too
        let sudo = Recorder::new(|_, _| false);
        cleanup_build_root_mounts(&o, 3, true, &sudo);
        let calls = sudo.calls();
        assert!(calls
            .iter()
            .any(|c| c.starts_with("/bin/rm -f ") && c.ends_with("dev/null")));
        assert_eq!(calls.len(), 3 + 2);
    }

    #[test]
    fn mounts_below_a_build_root_stop_the_build() {
        let info = "36 35 98:0 /mnt1 /tmp/br/scratch.0/mnt rw - ext3 /dev/x rw\n40 35 98:0 /other /var rw - ext3 /dev/x rw\n";
        let err = mount_source_check("/tmp/br/scratch.0/", info).expect_err("mounted");
        assert!(err.contains("/mnt1 ==> /tmp/br/scratch.0/mnt"), "{err}");
        assert!(!err.contains("/other"));
        assert!(mount_source_check("/tmp/other-root", info).is_ok());
    }
}
