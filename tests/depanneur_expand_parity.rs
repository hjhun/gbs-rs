//! Parity of dependency expansion (refresh_repo + expand_deps) with depanneur and Build.pm.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildconf::read_config_file;
use gbs_rs::depanneur::depsolve::Solver;
use gbs_rs::depanneur::repocache::{refresh_repo, RefreshOptions};
use gbs_rs::depanneur::repomd::{createrepomddeps, Fetcher};
use gbs_rs::depanneur::rpmspec::{parse, Source};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

struct NoNet;
impl Fetcher for NoNet {
    fn download(&self, _: &Path, url: &str) -> Result<(), String> {
        Err(format!("no network: {url}"))
    }
}

fn host() -> String {
    String::from_utf8(
        Command::new("uname")
            .arg("-m")
            .output()
            .expect("uname")
            .stdout,
    )
    .expect("utf8")
    .trim()
    .to_string()
}

/// A build root with cached repositories and the build configuration it used.
struct Setup {
    name: String,
    arch: String,
    conf: PathBuf,
    repos: Vec<PathBuf>,
}

fn setups() -> Vec<Setup> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut v = Vec::new();
    for (root, arch, conf) in [
        (
            "GBS-ROOT-6",
            "x86_64",
            "local/BUILD-ROOTS/scratch.x86_64.0/tizen_10_1_emulator.conf",
        ),
        (
            "GBS-ROOT-6",
            "armv7l",
            "local/BUILD-ROOTS/scratch.armv7l.0/tizen_7_0.conf",
        ),
    ] {
        let base = Path::new(&home).join(root);
        let cache = base.join("local/cache");
        let mut repos: Vec<PathBuf> = std::fs::read_dir(&cache)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.join("repodata/repomd.xml").exists())
                    .collect()
            })
            .unwrap_or_default();
        repos.sort();
        if base.join(conf).exists() && !repos.is_empty() {
            v.push(Setup {
                name: format!("{root}/{arch}"),
                arch: arch.into(),
                conf: base.join(conf),
                repos,
            });
        }
    }
    v
}

fn spec_list() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var("GBS_PARITY_SPEC_LIST")
        .ok()
        .map(|l| {
            std::fs::read_to_string(l)
                .expect("list")
                .lines()
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default();
    v.extend(
        std::fs::read_dir(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/depanneur"
        ))
        .expect("fixtures")
        .map(|e| e.expect("e").path())
        .filter(|p| p.extension().is_some_and(|e| e == "spec")),
    );
    v.sort();
    v
}

/// Words of each message sorted: Perl hash order makes candidate lists unordered.
fn norm(v: &Value) -> Value {
    let a = v.as_array().expect("array");
    let mut out: Vec<Value> = vec![a[0].clone()];
    let mut rest: Vec<String> = a[1..]
        .iter()
        .map(|x| {
            let mut w: Vec<&str> = x.as_str().unwrap_or("").split(' ').collect();
            if a[0].is_null() {
                w.sort_unstable();
            }
            w.join(" ")
        })
        .collect();
    if a[0].is_null() {
        rest.sort();
    }
    out.extend(rest.into_iter().map(Value::String));
    Value::Array(out)
}

#[test]
fn expand_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        eprintln!("skip: depanneur not installed");
        return;
    }
    let setups = setups();
    if setups.is_empty() {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    }
    let specs = spec_list();
    let tmp = tempfile::tempdir().expect("tmp");
    for s in &setups {
        let mut cache = String::new();
        for r in &s.repos {
            cache.push_str(
                &createrepomddeps(r.to_str().expect("utf8"), Path::new("/nonexistent"), &NoNet)
                    .expect("repo"),
            );
            cache.push_str("D:\n");
        }
        let dir = tmp.path().join(s.name.replace('/', "_"));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(".repo.cache"), &cache).expect("cache");
        let archs = arch_policy(&s.arch).expect("arch");
        let cfg = read_config_file(&s.arch, &host(), &s.conf).expect("conf");
        let mut spec_cfg = cfg.spec_config();
        spec_cfg.macros.push("%define opensuse_bs 0".into());
        let repo = refresh_repo(
            &cache,
            &RefreshOptions {
                archs: &archs,
                exportfilter: &cfg.exportfilter,
                dofileprovides: !cfg.fileprovides.is_empty(),
                use_higher_deps: false,
            },
        )
        .expect("refresh");
        let mut repo = repo;
        repo.index(&cfg.fileprovides);
        let mut solver = Solver::new(&cfg, repo);
        for rev in [1u8, 0] {
            let out = Command::new("perl")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/parity/expand_oracle.pl"
                ))
                .args([
                    s.conf.to_str().expect("utf8"),
                    &s.arch,
                    dir.join(".repo.cache").to_str().expect("utf8"),
                    &rev.to_string(),
                ])
                .args(&specs)
                .output()
                .expect("perl");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let want: Value = serde_json::from_slice(&out.stdout).expect("json");
            let mut bad = Vec::new();
            let mut ok = 0;
            for sp in &specs {
                let p = parse(&spec_cfg, Source::File(sp), None);
                let mut deps = p.deps.clone();
                if rev == 0 {
                    let have: std::collections::HashSet<&String> =
                        deps.iter().chain(&p.subpacks).collect();
                    let extra: Vec<String> = p
                        .prereqs
                        .iter()
                        .filter(|d| !have.contains(d) && !d.starts_with('%'))
                        .cloned()
                        .collect();
                    deps.extend(extra);
                }
                let got = match solver.get_build(&p.subpacks, &deps) {
                    Ok(v) => {
                        ok += 1;
                        let mut a = vec![json!(1)];
                        a.extend(v.into_iter().map(Value::String));
                        Value::Array(a)
                    }
                    Err(e) => {
                        let mut a = vec![Value::Null];
                        a.extend(e.into_iter().map(Value::String));
                        Value::Array(a)
                    }
                };
                let w = &want[sp.to_str().expect("utf8")];
                if norm(&got) != norm(w) {
                    bad.push(format!(
                        "{} rev={rev}\n  rust: {got}\n  perl: {w}",
                        sp.display()
                    ));
                }
            }
            eprintln!(
                "{} rev={rev}: {ok} of {} specs resolved, all match Perl",
                s.name,
                specs.len()
            );
            assert!(
                bad.is_empty(),
                "{}: {} of {} differ ({ok} resolved):\n{}",
                s.name,
                bad.len(),
                specs.len(),
                bad.iter().take(3).cloned().collect::<Vec<_>>().join("\n")
            );
            assert!(
                ok > 0 || specs.len() < 2,
                "{}: nothing resolved, test is vacuous",
                s.name
            );
        }
    }
}
