//! `expanddeps` parity: the native package list equals the Perl tool's for the same
//! repository cache and spec files.
//!
//! Needs `/usr/lib/build/expanddeps` and a real `.srcfiles.cache` (set
//! `GBS_PARITY_SRCCACHE`, default: the one of `~/GBS-ROOT-perf1`); the specs come from
//! `GBS_PARITY_SPEC_LIST` (one path per line) or the spec of the sources there.
use gbs_rs::depanneur::buildconf::read_config_dist;
use gbs_rs::depanneur::expanddeps::{run, Options};
use std::path::{Path, PathBuf};
use std::process::Command;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

#[test]
fn package_list_matches_expanddeps() {
    let cache_path = std::env::var("GBS_PARITY_SRCCACHE").map_or_else(
        |_| home().join("GBS-ROOT-perf1/local/BUILD-ROOTS/scratch.x86_64.0/.srcfiles.cache"),
        PathBuf::from,
    );
    let conf = Path::new("/var/tmp/hjhun-gbs/tizen_10_1_emulator.conf");
    if !Path::new("/usr/lib/build/expanddeps").exists() || !cache_path.exists() || !conf.exists() {
        eprintln!("skipped: needs expanddeps, a repository cache and the dist conf");
        return;
    }
    let specs: Vec<PathBuf> = match std::env::var("GBS_PARITY_SPEC_LIST") {
        Ok(l) => std::fs::read_to_string(l)
            .unwrap()
            .lines()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect(),
        Err(_) => {
            std::fs::read_dir(home().join("GBS-ROOT-perf1/local/sources/tizen_10_1_emulator"))
                .into_iter()
                .flatten()
                .flatten()
                .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "spec"))
                .collect()
        }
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
