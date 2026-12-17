//! `gbs chroot`
use crate::cli::ChrootArgs;
use crate::error::{gbs, Result};
use crate::log;
use crate::proc;
use crate::util::{abspath, s};
use std::path::{Path, PathBuf};

const DEV_FILES: &[&str] = &[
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
];

fn sudo(args: &[&str]) {
    let mut argv = vec!["sudo".to_string()];
    argv.extend(args.iter().map(|a| a.to_string()));
    if !matches!(proc::run(&argv, None), Ok(0)) {
        log::warning(&format!("command failed: {}", argv.join(" ")));
    }
}

/// Bind mounts of host devices into the build root; unmounted on drop.
struct DevMounts(Vec<PathBuf>);

impl DevMounts {
    fn create(root: &Path) -> DevMounts {
        let mut mounted = DevMounts(Vec::new());
        for f in DEV_FILES {
            let host = Path::new("/dev").join(f);
            if !host.exists() {
                continue;
            }
            let target = root.join("dev").join(f);
            let t = s(&target);
            if target.exists() {
                let _ = std::process::Command::new("sudo")
                    .args(["umount", "-l", &t])
                    .output();
            } else {
                sudo(&["touch", &t]);
            }
            sudo(&["mount", "--bind", &s(&host), &t]);
            mounted.0.push(target);
        }
        log::info("re-created dev bind mounts for container environment");
        mounted
    }
}

impl Drop for DevMounts {
    fn drop(&mut self) {
        for t in &self.0 {
            let _ = std::process::Command::new("sudo")
                .arg("umount")
                .arg("-l")
                .arg(t)
                .output();
        }
        log::info("cleaned up dev bind mounts");
    }
}

fn chroot_argv(root: &Path, as_root: bool) -> Vec<String> {
    let user = if as_root { "root" } else { "abuild" };
    let mut argv = vec!["sudo".to_string(), "chroot".into(), s(root), "su".into()];
    if !root.join("bin/bash").exists() {
        argv.extend(["-s".to_string(), "/bin/sh".into()]);
    }
    argv.push(user.into());
    argv
}

/// `gbs chroot` entry point.
///
/// # Errors
/// Fails if the build root is still locked or chroot cannot be started.
pub fn main(args: &ChrootArgs) -> Result<()> {
    let root = abspath(&args.buildroot);
    if root.join("not-ready").exists() {
        return gbs(format!("build root {} is not ready", root.display()));
    }
    log::info(&format!("chroot {}", root.display()));
    if !root.join("bin/sh").exists() && root.join("bin/dash").exists() {
        sudo(&["ln", "-sf", "dash", &s(root.join("bin/sh"))]);
    }
    sudo(&["cp", "/etc/resolv.conf", &s(root.join("etc/resolv.conf"))]);
    let container = Path::new("/run/.containerenv").exists() || Path::new("/.dockerenv").exists();
    let _mounts = container.then(|| DevMounts::create(&root));
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    std::env::set_var("PS1", format!("(tizen-build-env)@{} $ ", host.trim()));
    proc::run(&chroot_argv(&root, args.root), None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_depends_on_bash_presence() {
        let d = tempfile::tempdir().unwrap();
        assert!(chroot_argv(d.path(), false).ends_with(&[
            "-s".into(),
            "/bin/sh".into(),
            "abuild".into()
        ]));
        std::fs::create_dir(d.path().join("bin")).unwrap();
        std::fs::write(d.path().join("bin/bash"), "").unwrap();
        assert!(chroot_argv(d.path(), true).ends_with(&["su".into(), "root".into()]));
    }
    #[test]
    fn locked_root_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("not-ready"), "").unwrap();
        assert!(main(&ChrootArgs {
            buildroot: d.path().into(),
            root: false
        })
        .is_err());
    }
}
