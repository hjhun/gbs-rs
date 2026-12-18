//! `expanddeps` parity: the native package list equals the Perl tool's for the same
//! repository cache and spec files.
//!
//! Needs `/usr/lib/build/expanddeps` and a real `.srcfiles.cache` (set
//! `GBS_PARITY_SRCCACHE`, default: the one of the gbs.conf profile's build root,
//! see `common::setup_for`); the specs come from `GBS_PARITY_SPEC_LIST` (one path
//! per line) or the exported sources of that build root.
use gbs_rs::depanneur::buildconf::read_config_dist;
use gbs_rs::depanneur::expanddeps::{run, Options};
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

#[test]
fn package_list_matches_expanddeps() {
    let Some(p) = common::setup_for("x86_64") else {
        eprintln!("skipped: no gbs.conf profile build root with cached repositories");
        return;
    };
    let cache_path = std::env::var("GBS_PARITY_SRCCACHE").map_or_else(
        |_| {
            p.base
                .join("local/BUILD-ROOTS/scratch.x86_64.0/.srcfiles.cache")
        },
        PathBuf::from,
    );
    let conf = p.conf.as_path();
    if !Path::new("/usr/lib/build/expanddeps").exists() || !cache_path.exists() {
        eprintln!("skipped: needs expanddeps and {}", cache_path.display());
        return;
    }
    let dist = conf.file_stem().unwrap().to_string_lossy().into_owned();
    let specs: Vec<PathBuf> = match std::env::var("GBS_PARITY_SPEC_LIST") {
        Ok(l) => std::fs::read_to_string(l)
            .unwrap()
            .lines()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect(),
        Err(_) => std::fs::read_dir(p.base.join("local/sources").join(&dist))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "spec"))
            .collect(),
    };
    assert!(!specs.is_empty(), "no spec files found");
    let cache = std::fs::read_to_string(&cache_path).unwrap();
    let archpath = "x86_64:i686:i586:i486:i386:noarch";
    let hostarch = gbs_rs::util::hostarch();
    let cfg = read_config_dist(
        Some(conf.to_str().unwrap()),
        Some(archpath),
        Some("/usr/lib/build/configs"),
        &hostarch,
    )
    .unwrap();
    let archs: Vec<String> = archpath.split(':').map(str::to_string).collect();
    let mut bad = Vec::new();
    for spec in &specs {
        let want = Command::new("/usr/lib/build/expanddeps")
            .args(["--dist", conf.to_str().unwrap(), "--depfile"])
            .arg(&cache_path)
            .args([
                "--archpath",
                archpath,
                "--configdir",
                "/usr/lib/build/configs",
            ])
            .arg(spec)
            .output()
            .unwrap();
        let got = run(
            &cache,
            &Options {
                cfg: &cfg,
                archs: &archs,
                dist: conf.to_str().unwrap(),
                spec,
                use_higher_deps: false,
            },
        );
        match got {
            Ok(text) => {
                if !want.status.success() || text.as_bytes() != want.stdout.as_slice() {
                    bad.push(format!("{}: output differs", spec.display()));
                }
            }
            Err(errs) => {
                // the "have choice" lists follow Perl's hash order; the caller runs
                // the original after any error, so only the failure itself matters
                if want.status.success() {
                    bad.push(format!(
                        "{}: error {errs:?} but expanddeps works",
                        spec.display()
                    ));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} differ:\n{}",
        bad.len(),
        specs.len(),
        bad.join("\n")
    );
}
