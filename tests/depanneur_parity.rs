//! Parity of the Rust \`Build::Rpm::parse\` port against the Perl original.
use gbs_rs::depanneur::rpmspec::{parse, Parsed, Source, SpecConfig};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

fn oracle_available() -> bool {
    Path::new("/usr/lib/build/Build.pm").exists()
}

fn to_json(p: &Parsed) -> Value {
    let mut m = Map::new();
    for (k, v) in &p.fields {
        m.insert(k.clone(), json!(v));
    }
    m.insert("subpacks".into(), json!(p.subpacks));
    m.insert("deps".into(), json!(p.deps));
    if let Some(v) = &p.exclarch {
        m.insert("exclarch".into(), json!(v));
    }
    if let Some(v) = &p.badarch {
        m.insert("badarch".into(), json!(v));
    }
    if !p.prereqs.is_empty() {
        m.insert("prereqs".into(), json!(p.prereqs));
    }
    if p.configdependent {
        m.insert("configdependent".into(), json!(1));
    }
    if let Some(v) = &p.skipsrcrpm {
        m.insert("skipsrcrpm".into(), json!(v));
    }
    if p.multiversion {
        m.insert("multiversion".into(), json!(1));
    }
    Value::Object(m)
}

fn perl(arch: &str, specs: &[PathBuf]) -> Map<String, Value> {
    let out = Command::new("perl")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/parity/rpmspec_oracle.pl"
        ))
        .arg(arch)
        .args(specs)
        .output()
        .expect("run perl");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout)
        .expect("oracle json")
        .as_object()
        .expect("object")
        .clone()
}

fn corpus() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/depanneur"
    ))
    .expect("fixtures")
    .map(|e| e.expect("entry").path())
    .filter(|p| p.extension().is_some_and(|e| e == "spec"))
    .collect();
    if let Ok(list) = std::env::var("GBS_PARITY_SPEC_LIST") {
        v.extend(
            std::fs::read_to_string(list)
                .expect("list")
                .lines()
                .map(PathBuf::from),
        );
    }
    v.sort();
    v
}

#[test]
fn rpm_parse_matches_perl() {
    if !oracle_available() {
        eprintln!("skip: /usr/lib/build/Build.pm not installed");
        return;
    }
    let specs = corpus();
    for (arch, host) in [
        ("x86_64", "x86_64"),
        ("armv7l", "x86_64"),
        ("aarch64", "x86_64"),
    ] {
        let hostarch = String::from_utf8(
            Command::new("uname")
                .arg("-m")
                .output()
                .expect("uname")
                .stdout,
        )
        .expect("utf8");
        let _ = host;
        let cfg = SpecConfig::basic(arch, hostarch.trim());
        let want = perl(arch, &specs);
        let mut bad = Vec::new();
        for s in &specs {
            let got = to_json(&parse(&cfg, Source::File(s), None));
            let w = &want[s.to_str().expect("utf8 path")];
            if &got != w {
                bad.push(format!(
                    "{} [{arch}]\n  rust: {got}\n  perl: {w}",
                    s.display()
                ));
            }
        }
        assert!(
            bad.is_empty(),
            "{} of {} differ:\n{}",
            bad.len(),
            specs.len(),
            bad.iter().take(5).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}

#[test]
fn rpm_parse_missing_file_reports_error() {
    let r = parse(
        &SpecConfig::basic("x86_64", "x86_64"),
        Source::File(Path::new("/nonexistent/x.spec")),
        None,
    );
    assert_eq!(
        r.error.as_deref(),
        Some("open /nonexistent/x.spec: No such file or directory")
    );
    assert!(r.deps.is_empty() && r.subpacks.is_empty());
}
