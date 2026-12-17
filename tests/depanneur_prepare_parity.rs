//! Package collection and source export against the real depanneur
//! (`--export-only`): the exported source directories and the commit cache files
//! must be the same, and a second run must be served from the cache.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildconf::read_config_dist;
use gbs_rs::depanneur::prepare::{is_archive_filename, parse_packs, prepare, PrepareOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;
use common::{git, setup, FAKE_SUDO};

fn spec(name: &str) -> String {
    format!("Name: {name}\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nSource0: {name}-1.tar.gz\n%description\nd\n")
}

fn tree(root: &Path, repo: &str, pdir: &str, names: &[&str], gbs_conf: bool) -> PathBuf {
    let dir = root.join(repo);
    std::fs::create_dir_all(dir.join(pdir)).expect("mkdir");
    for n in names {
        std::fs::write(dir.join(pdir).join(format!("{n}.spec")), spec(n)).expect("spec");
        std::fs::write(dir.join(pdir).join(format!("{n}-1.tar.gz")), b"x").expect("src");
    }
    if gbs_conf {
        std::fs::write(
            dir.join(".gbs.conf"),
            format!("[general]\npackaging_dir={pdir}\n"),
        )
        .expect("conf");
    }
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

fn snapshot(dir: &Path, root: &Path, base: &Path, out: &mut BTreeMap<String, String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            snapshot(&p, root, base, out);
        } else {
            let rel = p.strip_prefix(base).expect("rel").display().to_string();
            let body = if rel.ends_with(".tar.gz") || rel.ends_with(".tar.bz2") {
                "<archive>".to_string()
            } else {
                std::fs::read_to_string(&p)
                    .unwrap_or_default()
                    .replace(&root.display().to_string(), "ROOT")
            };
            out.insert(rel, body);
        }
    }
}

#[test]
fn archive_names() {
    for n in [
        "a.tar.gz",
        "a.tgz",
        "a.zip",
        "a.tar",
        "a-1.tar.xz",
        "a.txz",
        "a.tar.bz2",
    ] {
        assert!(is_archive_filename(n), "{n}");
    }
    for n in ["a", "a.gz", "a.patch", "a.xz", "tar"] {
        assert!(!is_archive_filename(n), "{n}");
    }
}

#[test]
fn prepare_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        eprintln!("skip: depanneur not installed");
        return;
    }
    let Some((_, conf, repos)) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let tmp = tempfile::tempdir().expect("tmp");
    let t = tmp.path();
    let trees = t.join("trees");
    tree(&trees, "alpha", "packaging", &["alpha"], false);
    tree(&trees, "pair", "packaging", &["one", "two"], false);
    tree(&trees, "custom", "rpm", &["custom"], true);
    let bin = t.join("fakebin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    use std::os::unix::fs::PermissionsExt;
    let wr = |name: &str, body: &str| {
        let f = bin.join(name);
        std::fs::write(&f, body).expect("script");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    };
    wr("sudo", FAKE_SUDO);
    wr(
        "gbs",
        &format!("#!/bin/sh\nexec {} \"$@\"\n", env!("CARGO_BIN_EXE_gbs-rs")),
    );

    let archs = arch_policy("x86_64").expect("policy");
    let hostarch = gbs_rs::util::hostarch();
    let mut cfg = read_config_dist(
        Some(&dist),
        Some(&archs.join(":")),
        Some(&conf.parent().expect("dir").display().to_string()),
        &hostarch,
    )
    .expect("conf");
    cfg.macros.push("%define opensuse_bs 0".into());
    let mut spec_cfg = cfg.spec_config();
    spec_cfg.macros = cfg.macros.clone();

    let pb = t.join("perl/root");
    let rb = t.join("rust/root");
    std::fs::create_dir_all(&pb).expect("mkdir");
    std::fs::create_dir_all(&rb).expect("mkdir");
    let src = |b: &Path| b.join(format!("local/sources/{dist}"));
    let mut first: Option<Vec<String>> = None;
    for round in 0..2 {
        let mut cmd = Command::new("/usr/bin/depanneur");
        cmd.current_dir(&trees)
            .env("TIZEN_BUILD_ROOT", &pb)
            .env("SUDO_LOG", t.join("sudo.log"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .arg("--arch=x86_64")
            .arg(format!("--dist={dist}"))
            .arg(format!(
                "--configdir={}",
                conf.parent().expect("dir").display()
            ))
            .arg(format!("--path={}", trees.display()))
            .arg("--style=git")
            .arg("--packaging-dir=packaging")
            .arg("--export-only");
        for r in &repos {
            cmd.arg(format!("--repository={}", r.display()));
        }
        let out = cmd.output().expect("depanneur");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );

        let o = PrepareOptions {
            pkg_path: src(&rb),
            srpm_repo_path: rb.join(format!("local/repos/{dist}/x86_64/SRPMS")),
            commit: "HEAD".into(),
            packaging_dir: "packaging".into(),
            exe: Some(PathBuf::from(env!("CARGO_BIN_EXE_gbs-rs"))),
            threads: 4,
            ..PrepareOptions::default()
        };
        let got = prepare(&o, &spec_cfg, &trees).expect("prepare");
        assert!(got.export_errors.is_empty(), "{:?}", got.export_errors);

        let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
        snapshot(&src(&pb), &pb, &src(&pb), &mut a);
        snapshot(&src(&rb), &rb, &src(&rb), &mut b);
        assert!(!a.is_empty(), "perl exported nothing");
        assert_eq!(b, a, "round {round}: exported sources and cache");

        let mut names: Vec<String> = got
            .packs
            .iter()
            .map(|p| p.filename.replace(&rb.display().to_string(), "ROOT"))
            .collect();
        names.sort();
        let want: Vec<String> = a
            .keys()
            .filter(|k| {
                k.strip_suffix(".spec").is_some_and(|s| {
                    s.split_once('/')
                        .is_some_and(|(d, f)| d == format!("{f}-1-1"))
                })
            })
            .map(|k| format!("ROOT/local/sources/{dist}/{k}"))
            .collect();
        assert_eq!(names, want, "round {round}: spec list");
        if let Some(f) = &first {
            assert_eq!(&names, f, "cached run returns the same specs");
        }
        first = Some(names);

        let (packs, sub) = parse_packs(&spec_cfg, &archs, &[], &got.packs);
        assert_eq!(packs.len(), 4);
        assert_eq!(packs["one"].source.as_deref(), Some("one-1.tar.gz"));
        assert_eq!(sub["alpha"], "alpha");
    }
}

#[test]
fn failed_export_is_reported_and_leaves_no_cache() {
    let tmp = tempfile::tempdir().expect("tmp");
    let t = tmp.path();
    let trees = t.join("trees");
    tree(&trees, "alpha", "packaging", &["alpha"], false);
    let archs = arch_policy("x86_64").expect("policy");
    let mut spec_cfg = gbs_rs::depanneur::rpmspec::SpecConfig::basic("x86_64", "x86_64");
    spec_cfg.macros.push("%define opensuse_bs 0".into());
    let o = PrepareOptions {
        pkg_path: t.join("src"),
        srpm_repo_path: t.join("srpms"),
        commit: "HEAD".into(),
        packaging_dir: "packaging".into(),
        exe: Some(PathBuf::from("/bin/false")),
        threads: 1,
        ..PrepareOptions::default()
    };
    let got = prepare(&o, &spec_cfg, &trees).expect("prepare");
    assert!(got.packs.is_empty());
    assert_eq!(got.export_errors.len(), 1);
    assert_eq!(got.export_errors[0].package_name, "alpha-1-1");
    assert!(!t.join("src/cache/alpha-1-1").exists());
    let _ = archs;
}
