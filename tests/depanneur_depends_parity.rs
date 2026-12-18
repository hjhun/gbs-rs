//! End to end: \`depanneur --depends\` against the Rust port on generated git trees.
use gbs_rs::depanneur::depends::{run, DependsOptions, Outcome};
use std::path::{Path, PathBuf};

mod common;
use common::{binary_names, make_tree, setup, NoNet};
use std::process::Command;

fn opts(root: &Path, build_root: &Path, conf: &Path, repos: &[PathBuf]) -> DependsOptions {
    DependsOptions {
        arch: "x86_64".into(),
        dist: conf
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned(),
        configdir: Some(conf.parent().expect("dir").display().to_string()),
        build_root: build_root.to_path_buf(),
        repos: repos.iter().map(|r| r.display().to_string()).collect(),
        path: root.display().to_string(),
        packaging_dir: "packaging".into(),
        style: "git".into(),
        commit: "HEAD".into(),
        ..DependsOptions::default()
    }
}

fn perl(o: &DependsOptions) -> bool {
    let mut cmd = Command::new("/usr/bin/depanneur");
    cmd.env("TIZEN_BUILD_ROOT", &o.build_root)
        .arg("--depends")
        .arg(format!("--arch={}", o.arch))
        .arg(format!("--dist={}", o.dist))
        .arg(format!(
            "--configdir={}",
            o.configdir.as_deref().unwrap_or("")
        ))
        .arg(format!("--path={}", o.path))
        .arg(format!("--packaging-dir={}", o.packaging_dir))
        .arg("--style=git");
    if o.local_only {
        cmd.arg("--depends-local-only");
    }
    for r in &o.repos {
        cmd.arg(format!("--repository={r}"));
    }
    cmd.output().expect("depanneur").status.success()
}

fn xmls(build_root: &Path, o: &DependsOptions) -> (String, String) {
    let d = build_root.join(format!("local/depends/{}/{}", o.dist, o.arch));
    let read = |k: &str| {
        std::fs::read_to_string(d.join(format!("{}_{}_{k}.xml", o.dist, o.arch))).expect("xml")
    };
    (read("pkgdepends"), read("revpkgdepends"))
}

#[test]
fn depends_xml_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        eprintln!("skip: depanneur not installed");
        return;
    }
    let Some((_, conf, repos)) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let names = binary_names(&conf, &repos);
    let mut with_edges = 0;
    for (seed, n) in [(1u64, 6usize), (2, 10), (3, 14), (4, 8)] {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("tree");
        make_tree(&root, &names, n, seed, false);
        let (pb, rb) = (tmp.path().join("perl-root"), tmp.path().join("rust-root"));
        let po = opts(&root, &pb, &conf, &repos);
        let ro = opts(&root, &rb, &conf, &repos);
        assert!(perl(&po), "depanneur failed (seed {seed})");
        match run(&ro, &NoNet).expect("rust") {
            Outcome::Done => {}
            // a cycle through repository packages is broken by the Perl tool
            // itself; the native port hands such trees over on purpose
            Outcome::External(why) if why.contains("cycle") => continue,
            other => panic!("seed {seed}: {other:?}"),
        }
        let (pd, prd) = xmls(&pb, &po);
        let (rd, rrd) = xmls(&rb, &ro);
        assert_eq!(rd, pd, "pkgdepends differs (seed {seed})");
        assert_eq!(rrd, prd, "revpkgdepends differs (seed {seed})");
        if pd.contains("<pkgdep>") {
            with_edges += 1;
        }
    }
    assert!(
        with_edges > 0,
        "no generated tree had dependency edges: test is vacuous"
    );
}

#[test]
fn cyclic_trees_fall_back_to_the_perl_tool() {
    let Some((_, conf, repos)) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let names = binary_names(&conf, &repos);
    for seed in 1..40u64 {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("tree");
        make_tree(&root, &names, 5, seed, true);
        let o = opts(&root, &tmp.path().join("r"), &conf, &repos);
        if let Outcome::External(why) = run(&o, &NoNet).expect("rust") {
            assert!(why.contains("cycle"), "{why}");
            return;
        }
    }
    panic!("no generated tree produced a cycle: test is vacuous");
}

/// x86_64 rpm files of a local GBS repository, to play the local build output.
fn local_rpms() -> Vec<PathBuf> {
    let Ok(home) = std::env::var("HOME") else {
        return Vec::new();
    };
    let mut best: Vec<PathBuf> = Vec::new();
    for e in std::fs::read_dir(&home).into_iter().flatten().flatten() {
        let dir = e.path().join("local/repos/tizen/x86_64/RPMS");
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|x| x == "rpm"))
            .collect();
        if files.len() > best.len() {
            best = files;
        }
    }
    best.sort();
    best
}

fn rpm_names(files: &[PathBuf]) -> Vec<String> {
    let mut v: Vec<String> = files
        .iter()
        .filter_map(|f| f.file_name()?.to_str().map(str::to_string))
        .filter(|n| !n.ends_with(".src.rpm"))
        .filter_map(|n| n.rsplitn(3, '-').nth(2).map(str::to_string))
        .collect();
    v.sort();
    v.dedup();
    v
}

#[test]
fn local_repository_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        eprintln!("skip: depanneur not installed");
        return;
    }
    let Some((_, conf, repos)) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let rpms = local_rpms();
    if rpms.len() < 5 {
        eprintln!("skip: no local rpm repository to copy");
        return;
    }
    let names = rpm_names(&rpms);
    let mut with_edges = 0;
    for (seed, n, local_only) in [
        (11u64, 6usize, false),
        (12, 8, true),
        (13, 10, true),
        (14, 7, false),
    ] {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("tree");
        make_tree(&root, &names, n, seed, false);
        let (pb, rb) = (tmp.path().join("perl-root"), tmp.path().join("rust-root"));
        let mut po = opts(&root, &pb, &conf, &repos);
        let mut ro = opts(&root, &rb, &conf, &repos);
        po.local_only = local_only;
        ro.local_only = local_only;
        for (b, o) in [(&pb, &po), (&rb, &ro)] {
            let d = b.join(format!("local/repos/{}/x86_64/RPMS", o.dist));
            std::fs::create_dir_all(&d).expect("mkdir");
            for f in &rpms {
                std::fs::copy(f, d.join(f.file_name().expect("name"))).expect("copy");
            }
        }
        assert!(perl(&po), "depanneur failed (seed {seed})");
        assert_eq!(run(&ro, &NoNet).expect("rust"), Outcome::Done);
        let (pd, prd) = xmls(&pb, &po);
        let (rd, rrd) = xmls(&rb, &ro);
        assert_eq!(
            rd, pd,
            "pkgdepends differs (seed {seed}, local_only {local_only})"
        );
        assert_eq!(rrd, prd, "revpkgdepends differs (seed {seed})");
        if pd.contains("<pkgdep>") {
            with_edges += 1;
        }
    }
    assert!(
        with_edges > 0,
        "no tree had dependency edges: test is vacuous"
    );
}
