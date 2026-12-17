//! Parity of the Rust \`createrepomddeps\` port against the Perl tool.
use gbs_rs::depanneur::repomd::{createrepomddeps, Fetcher};
use std::path::{Path, PathBuf};
use std::process::Command;

struct NoNet;
impl Fetcher for NoNet {
    fn download(&self, _: &Path, url: &str) -> Result<(), String> {
        Err(format!("no network in tests: {url}"))
    }
}

fn repo_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let home = std::env::var("HOME").unwrap_or_default();
    if let Ok(list) = std::env::var("GBS_PARITY_REPO_LIST") {
        v.extend(
            std::fs::read_to_string(list)
                .expect("list")
                .lines()
                .map(PathBuf::from),
        );
    } else if let Ok(rd) = std::fs::read_dir(&home) {
        for e in rd.flatten() {
            let cache = e.path().join("local/cache");
            if e.file_name().to_string_lossy().starts_with("GBS-ROOT") {
                if let Ok(c) = std::fs::read_dir(cache) {
                    v.extend(c.flatten().map(|e| e.path()));
                }
            }
        }
    }
    v.retain(|d| d.join("repodata/repomd.xml").exists());
    v.sort();
    v.dedup_by_key(|d| d.file_name().map(std::ffi::OsStr::to_owned));
    v
}

fn perl(dir: &Path) -> (String, bool) {
    let out = Command::new("perl")
        .arg("/usr/lib/build/createrepomddeps")
        .arg(dir)
        .env("BUILD_DIR", "/usr/lib/build")
        .output()
        .expect("run perl");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.success(),
    )
}

#[test]
fn createrepomddeps_matches_perl() {
    if !Path::new("/usr/lib/build/createrepomddeps").exists() {
        eprintln!("skip: build tools not installed");
        return;
    }
    let dirs = repo_dirs();
    if dirs.is_empty() {
        eprintln!("skip: no cached repositories found");
        return;
    }
    for d in &dirs {
        let (want, ok) = perl(d);
        assert!(ok, "perl failed on {}", d.display());
        let got = createrepomddeps(d.to_str().expect("utf8"), Path::new("/nonexistent"), &NoNet)
            .expect("rust");
        assert!(!want.is_empty(), "empty oracle output for {}", d.display());
        if got != want {
            let first = got.lines().zip(want.lines()).position(|(a, b)| a != b);
            panic!(
                "{} differs at line {first:?}\n rust: {:?}\n perl: {:?}",
                d.display(),
                first.map(|i| got.lines().nth(i)),
                first.map(|i| want.lines().nth(i))
            );
        }
    }
}

#[test]
fn missing_repomd_fails_like_perl() {
    let dir = tempfile::tempdir().expect("tmp");
    let err = createrepomddeps(
        dir.path().to_str().expect("utf8"),
        Path::new("/nonexistent"),
        &NoNet,
    )
    .unwrap_err();
    assert_eq!(
        err,
        format!(
            "repo {} does not contain a repomd.xml file\n",
            dir.path().display()
        )
    );
}

#[test]
fn stale_primary_in_local_repo_is_inconsistent() {
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::create_dir(dir.path().join("repodata")).expect("mkdir");
    std::fs::write(
        dir.path().join("repodata/repomd.xml"),
        r#"<repomd><data type="primary"><location href="repodata/x-primary.xml.gz"/><size>5</size></data></repomd>"#,
    )
    .expect("write");
    let err = createrepomddeps(
        dir.path().to_str().expect("utf8"),
        Path::new("/nonexistent"),
        &NoNet,
    )
    .unwrap_err();
    assert!(err.starts_with("inconsistent repodata in "), "{err}");
}
