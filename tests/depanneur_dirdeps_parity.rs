//! `createdirdeps` (rpm header reader) against the real Perl tool.
use gbs_rs::depanneur::dirdeps::createdirdeps;
use std::path::{Path, PathBuf};
use std::process::Command;

fn perl(dir: &str) -> String {
    let o = Command::new("/usr/lib/build/createdirdeps")
        .arg(dir)
        .output()
        .expect("createdirdeps");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn rpm_dirs() -> Vec<PathBuf> {
    if let Ok(l) = std::env::var("GBS_PARITY_RPM_DIRS") {
        return l.split(':').map(PathBuf::from).collect();
    }
    let Ok(home) = std::env::var("HOME") else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&home) {
        for e in rd.flatten() {
            if !e.file_name().to_string_lossy().starts_with("GBS-ROOT") {
                continue;
            }
            let repos = e.path().join("local/repos");
            for dist in std::fs::read_dir(&repos).into_iter().flatten().flatten() {
                for arch in std::fs::read_dir(dist.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let r = arch.path().join("RPMS");
                    if r.is_dir() {
                        dirs.push(r);
                    }
                }
            }
        }
    }
    dirs.sort();
    dirs.truncate(6);
    dirs
}

fn sorted(t: &str) -> Vec<&str> {
    let mut v: Vec<&str> = t.lines().collect();
    v.sort_unstable();
    v
}

#[test]
fn matches_perl_on_real_rpm_dirs() {
    if !Path::new("/usr/lib/build/createdirdeps").exists() {
        eprintln!("skip: build scripts not installed");
        return;
    }
    let dirs = rpm_dirs();
    if dirs.is_empty() {
        eprintln!("skip: no rpm directories");
        return;
    }
    let mut lines = 0;
    for d in dirs {
        let s = d.to_str().expect("utf8");
        let (p, r) = (perl(s), createdirdeps(s).expect("rust"));
        assert_eq!(sorted(&r), sorted(&p), "{s}: content differs");
        assert_eq!(r, p, "{s}: same lines, different order");
        lines += p.lines().count();
    }
    assert!(lines > 0, "no package lines compared: test is vacuous");
}

#[test]
fn skips_what_perl_skips() {
    if !Path::new("/usr/lib/build/createdirdeps").exists() {
        return;
    }
    let src: Vec<PathBuf> = rpm_dirs()
        .into_iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "rpm"))
        .take(3)
        .collect();
    if src.len() < 2 {
        return;
    }
    let t = tempfile::tempdir().expect("tmp");
    let root = t.path().join("r");
    std::fs::create_dir_all(root.join("sub/deeper")).expect("mkdir");
    for (i, p) in src.iter().enumerate() {
        let dst = if i == 0 {
            root.join("sub/deeper")
        } else {
            root.clone()
        };
        std::fs::copy(p, dst.join(p.file_name().expect("name"))).expect("copy");
    }
    std::fs::write(root.join("broken-1-1.noarch.rpm"), b"not an rpm").expect("w");
    std::fs::write(root.join("x-1-1.src.rpm"), b"x").expect("w");
    std::fs::write(root.join("x-1-1.noarch.patch.rpm"), b"x").expect("w");
    std::fs::write(root.join("notes.txt"), b"x").expect("w");
    std::os::unix::fs::symlink(&src[1], root.join("sub/link.rpm")).expect("link");
    std::os::unix::fs::symlink(root.join("sub"), root.join("loopdir")).expect("link");
    let s = root.to_str().expect("utf8");
    let (p, r) = (perl(s), createdirdeps(s).expect("rust"));
    assert_eq!(sorted(&r), sorted(&p));
    assert!(!r.is_empty());
    // a missing directory prints nothing in both
    let gone = t.path().join("gone");
    let g = gone.to_str().expect("utf8");
    assert_eq!(createdirdeps(g).expect("rust"), perl(g));
}

#[test]
fn deb_packages_are_left_to_perl() {
    let t = tempfile::tempdir().expect("tmp");
    std::fs::write(t.path().join("a_1_all.deb"), b"x").expect("w");
    assert!(createdirdeps(t.path().to_str().expect("utf8")).is_err());
}
