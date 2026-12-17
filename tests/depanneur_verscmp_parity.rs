//! Parity of the Rust \`verscmp\` against \`Build::Rpm::verscmp\`.
use gbs_rs::depanneur::rpmver::verscmp;
use std::io::Write;
use std::process::{Command, Stdio};

fn corpus() -> Vec<(String, String, u8)> {
    let atoms = [
        "",
        "0",
        "1",
        "01",
        "1.0",
        "1.0.0",
        "1.0a",
        "1.0b",
        "1.0~rc1",
        "1.0~rc2",
        "1.0^git1",
        "2",
        "10",
        "9",
        "1.a",
        "a1",
        "A",
        "a",
        "1_2",
        "1+2",
        "1.0.1",
        "1:1.0",
        "2:0.1",
        "0:3",
        "1.0-1",
        "1.0-2",
        "1.0-10",
        "1.0-1.1",
        "1.0-r1",
        "1.0-0.1",
        "a-b-c",
        "-1",
        "1-",
        ".",
        "~",
        "~~",
        "1~",
        "1.0~",
        "3.4.5-2.1",
        "3.4.5-2.1 1373460453-x86_64",
        "acl-2.2.49-2.1 1373460453-i586",
    ];
    let mut v = Vec::new();
    for a in atoms {
        for b in atoms {
            for d in [0u8, 1] {
                v.push((a.to_string(), b.to_string(), d));
            }
        }
    }
    v
}

#[test]
fn verscmp_matches_perl() {
    if !std::path::Path::new("/usr/lib/build/Build/Rpm.pm").exists() {
        eprintln!("skip: build tools not installed");
        return;
    }
    let cases = corpus();
    let mut child = Command::new("perl")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/parity/verscmp_oracle.pl"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("perl");
    let mut input = String::new();
    for (a, b, d) in &cases {
        input.push_str(&format!("{a}\t{b}\t{d}\n"));
    }
    let mut stdin = child.stdin.take().expect("stdin");
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()).expect("write"));
    let out = child.wait_with_output().expect("wait");
    writer.join().expect("join");
    let want: Vec<i32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.parse().expect("int"))
        .collect();
    assert_eq!(want.len(), cases.len());
    let bad: Vec<String> = cases
        .iter()
        .zip(&want)
        .filter(|((a, b, d), w)| verscmp(a, b, *d == 1) != **w)
        .map(|((a, b, d), w)| {
            format!(
                "verscmp({a:?},{b:?},{d}) perl={w} rust={}",
                verscmp(a, b, *d == 1)
            )
        })
        .collect();
    assert!(
        bad.is_empty(),
        "{} differ, e.g.:\n{}",
        bad.len(),
        bad.iter().take(8).cloned().collect::<Vec<_>>().join("\n")
    );
}
