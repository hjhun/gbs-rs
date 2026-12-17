//! Parity of the Rust \`Build::read_config\` port against the Perl original.
use gbs_rs::depanneur::buildconf::{read_config_file, BuildConfig};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn perl(arch: &str, confs: &[PathBuf]) -> serde_json::Map<String, Value> {
    let out = Command::new("perl")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/parity/buildconf_oracle.pl"
        ))
        .arg(arch)
        .args(confs)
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
    .filter(|p| p.extension().is_some_and(|e| e == "conf"))
    .collect();
    if let Ok(dir) = std::fs::read_dir("/usr/lib/build/configs") {
        v.extend(
            dir.map(|e| e.expect("entry").path())
                .filter(|p| p.extension().is_some_and(|e| e == "conf")),
        );
    }
    if let Ok(list) = std::env::var("GBS_PARITY_CONF_LIST") {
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

#[test]
fn read_config_matches_perl() {
    if !Path::new("/usr/lib/build/Build.pm").exists() {
        eprintln!("skip: /usr/lib/build/Build.pm not installed");
        return;
    }
    let confs = corpus();
    for arch in ["x86_64", "armv7l"] {
        let want = perl(arch, &confs);
        let mut bad = Vec::new();
        for c in &confs {
            let got: BuildConfig = read_config_file(arch, &host(), c).expect("readable");
            let w = &want[c.to_str().expect("utf8")];
            let g = got.to_json();
            if &g != w {
                let keys: Vec<&String> = w
                    .as_object()
                    .expect("obj")
                    .keys()
                    .filter(|k| g.get(k.as_str()) != w.get(k.as_str()))
                    .collect();
                bad.push(format!("{} [{arch}] differs in {keys:?}", c.display()));
                for k in keys.iter().take(2) {
                    bad.push(format!(
                        "  {k}: rust={:?}\n  {k}: perl={:?}",
                        g.get(k.as_str()),
                        w.get(k.as_str())
                    ));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}

#[test]
fn read_config_dist_matches_perl() {
    if !Path::new("/usr/lib/build/Build.pm").exists() {
        eprintln!("skip: /usr/lib/build/Build.pm not installed");
        return;
    }
    let dir = "/usr/lib/build/configs";
    let dists = [
        "11.4",
        "sl11.4",
        "11.4-extra",
        "sl15.3-x",
        "nonexistent-dist",
        "default",
        "debian",
    ];
    let out = Command::new("perl")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/parity/dist_oracle.pl"
        ))
        .args([dir, "x86_64:i586"])
        .args(dists)
        .output()
        .expect("run perl");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want: Value = serde_json::from_slice(&out.stdout).expect("json");
    for d in dists {
        let got = gbs_rs::depanneur::buildconf::read_config_dist(
            Some(d),
            Some("x86_64:i586"),
            Some(dir),
            &host(),
        )
        .map_or_else(|e| serde_json::json!({ "error": e }), |c| c.to_json());
        assert_eq!(got, want[d], "dist {d}");
    }
}
