//! Build order and failure handling of the scheduler against the real
//! depanneur, whose `sudo /usr/bin/build` is replaced by a recorder.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildconf::read_config_dist;
use gbs_rs::depanneur::depsolve::Solver;
use gbs_rs::depanneur::repocache::{refresh_repo, RefreshOptions};
use gbs_rs::depanneur::repomd::createrepomddeps;
use gbs_rs::depanneur::rpmspec::{parse, Source};
use gbs_rs::depanneur::schedule::{execute, Graph, Scheduler};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

mod common;
use common::{binary_names, make_tree, setup, NoNet};

struct PerlRun {
    /// Packages `build` was started for, in order.
    builds: Vec<String>,
    output: String,
}

fn perl(
    conf: &Path,
    repos: &[PathBuf],
    tree: &Path,
    build_root: &Path,
    flags: &[&str],
    fail: Option<&str>,
) -> PerlRun {
    let tmp = build_root.parent().expect("parent");
    let bin = tmp.join("fakebin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let log = tmp.join("sudo.log");
    let fake = bin.join("sudo");
    std::fs::write(
        &fake,
        "#!/bin/bash\nif [ \"$1\" = /usr/bin/build ]; then\n  printf '%s\\n' \"$*\" >> \"$SUDO_LOG\"\n  case \"$*\" in *\"/$FAIL_PKG-1-1/\"*) exit 1;; esac\nfi\nexit 0\n",
    )
    .expect("fake");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let mut cmd = Command::new("/usr/bin/depanneur");
    cmd.current_dir(tree)
        .env("SUDO_LOG", &log)
        .env("FAIL_PKG", fail.unwrap_or("-none-"))
        .env("TIZEN_BUILD_ROOT", build_root)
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
        .arg(format!("--path={}", tree.display()))
        .arg("--style=git")
        .arg("--packaging-dir=packaging");
    for r in repos {
        cmd.arg(format!("--repository={}", r.display()));
    }
    cmd.args(flags);
    let out = cmd.output().expect("depanneur");
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let builds = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let spec = l.split(' ').find(|w| w.ends_with(".spec"))?;
            Path::new(spec)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .collect();
    PerlRun { builds, output }
}

/// The graph depanneur derives with `update_pkgddeps`.
fn graph_of(conf: &Path, repos: &[PathBuf], tree: &Path) -> (Graph, Vec<String>, BTreeSet<String>) {
    let archs = arch_policy("x86_64").expect("policy");
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let mut cfg = read_config_dist(
        Some(&dist),
        Some(&archs.join(":")),
        Some(&conf.parent().expect("dir").display().to_string()),
        "x86_64",
    )
    .expect("config");
    cfg.macros.push("%define opensuse_bs 0".into());
    let mut spec_cfg = cfg.spec_config();
    spec_cfg.macros = cfg.macros.clone();
    let mut cache = String::new();
    for r in repos {
        cache.push_str(
            &createrepomddeps(r.to_str().expect("utf8"), Path::new("/nonexistent"), &NoNet)
                .expect("repo"),
        );
        cache.push_str("D:\n");
    }
    let mut repo = refresh_repo(
        &cache,
        &RefreshOptions {
            archs: &archs,
            exportfilter: &cfg.exportfilter,
            dofileprovides: !cfg.fileprovides.is_empty(),
            use_higher_deps: false,
        },
    )
    .expect("repo");
    repo.index(&cfg.fileprovides);
    let mut solver = Solver::new(&cfg, repo);

    let mut specs: Vec<PathBuf> = std::fs::read_dir(tree)
        .expect("tree")
        .flatten()
        .map(|e| e.path().join("packaging"))
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "spec"))
        .collect();
    specs.sort();
    let mut parsed = Vec::new();
    let mut sub_to_main: BTreeMap<String, String> = BTreeMap::new();
    for s in &specs {
        let p = parse(&spec_cfg, Source::File(s), None);
        let name = p.fields.get("name").cloned().expect("name");
        for sp in &p.subpacks {
            sub_to_main.insert(sp.clone(), name.clone());
        }
        parsed.push((name, p));
    }
    let mut raw: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, p) in &parsed {
        let bdeps = solver.direct_deps(&p.deps, &p.prereqs, &p.subpacks);
        let sos: Vec<String> = bdeps
            .iter()
            .filter_map(|d| sub_to_main.get(d).cloned())
            .collect();
        raw.insert(name.clone(), sos);
    }
    let mut errors = BTreeSet::new();
    for (name, p) in &parsed {
        if solver.get_build(&p.subpacks, &p.deps).is_err() {
            errors.insert(name.clone());
        }
    }
    let names: Vec<String> = raw.keys().cloned().collect();
    (Graph::new(&raw, &HashSet::new(), &[]), names, errors)
}

fn rust_order(
    g: &Graph,
    total: usize,
    errors: &BTreeSet<String>,
    stop_on_failure: bool,
    fail: Option<&str>,
) -> Vec<String> {
    let order = g.top_order().expect("no circle");
    let mut s = Scheduler::new(order, g.clone(), total, HashSet::new(), 1);
    s.stop_on_failure = stop_on_failure;
    s.tmp_expansion_errors = errors.clone();
    s.expansion_errors = BTreeSet::new();
    let errors = errors.clone();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (seen2, fail) = (Arc::clone(&seen), fail.map(str::to_string));
    execute(
        &mut s,
        Arc::new(move |name: &str, _| {
            seen2.lock().expect("lock").push(name.to_string());
            i32::from(fail.as_deref() == Some(name))
        }),
        &mut || errors.clone(),
        &AtomicBool::new(false),
    );
    let v = seen.lock().expect("lock").clone();
    v
}

#[test]
fn build_order_matches_depanneur() {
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
    for (seed, n) in [(21u64, 8usize), (22, 12), (23, 10)] {
        let tmp = tempfile::tempdir().expect("tmp");
        let tree = tmp.path().join("tree");
        make_tree(&tree, &names, n, seed, false);
        let (g, all, errors) = graph_of(&conf, &repos, &tree);
        if g.ddeps.values().any(|d| !d.is_empty()) {
            with_edges += 1;
        }
        let want = perl(&conf, &repos, &tree, &tmp.path().join("r1/root"), &[], None);
        assert_eq!(
            rust_order(&g, all.len(), &errors, false, None),
            want.builds,
            "seed {seed}"
        );
        // the second package of the order fails; the others go on
        let victim =
            want.builds.get(1).cloned().unwrap_or_else(|| {
                panic!("two packages expected, depanneur said:\n{}", want.output)
            });
        let want = perl(
            &conf,
            &repos,
            &tree,
            &tmp.path().join("r2/root"),
            &[],
            Some(&victim),
        );
        assert_eq!(
            rust_order(&g, all.len(), &errors, false, Some(&victim)),
            want.builds,
            "seed {seed}: keep going after {victim}"
        );
        let want = perl(
            &conf,
            &repos,
            &tree,
            &tmp.path().join("r3/root"),
            &["--fail-fast"],
            Some(&victim),
        );
        assert_eq!(
            rust_order(&g, all.len(), &errors, true, Some(&victim)),
            want.builds,
            "seed {seed}: fail fast at {victim}"
        );
    }
    assert!(with_edges > 0, "no tree had dependencies: test is vacuous");
}

#[test]
fn circles_match_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        return;
    }
    let Some((_, conf, repos)) = setup() else {
        return;
    };
    let names = binary_names(&conf, &repos);
    for seed in 1..40u64 {
        let tmp = tempfile::tempdir().expect("tmp");
        let tree = tmp.path().join("tree");
        make_tree(&tree, &names, 5, seed, true);
        let (g, _, _) = graph_of(&conf, &repos, &tree);
        let Err(c) = g.top_order() else { continue };
        let run = perl(&conf, &repos, &tree, &tmp.path().join("root"), &[], None);
        assert!(run.builds.is_empty(), "seed {seed}: builds started");
        assert!(
            run.output.contains("circle found"),
            "seed {seed}: {}",
            run.output
        );
        assert_eq!(c.0.first(), c.0.last());
        return;
    }
    panic!("no generated tree had a circle: test is vacuous");
}
