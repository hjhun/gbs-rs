//! The whole `gbs build` flow against the real depanneur: same privileged
//! commands in the same order, same repository tree and same report.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::build::{run, BuildRun, Outcome};
use gbs_rs::depanneur::buildcmd::{online_cpus, BuildOptions};
use gbs_rs::depanneur::prepare::PrepareOptions;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

mod common;
use common::{binary_names, make_tree, sample, setup, Fake, NoNet, FAKE_SUDO};

fn id(flag: &str) -> u32 {
    let out = Command::new("id").arg(flag).output().expect("id");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("id")
}

fn listing(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let rel = e
                .path()
                .strip_prefix(base)
                .expect("prefix")
                .display()
                .to_string();
            if e.path().is_dir() {
                out.push(format!("{rel}/"));
                walk(base, &e.path(), out);
            } else if rel == "report.json" || rel == "index.html" {
                out.push(rel);
            } else if rel.starts_with("repodata/") {
                out.push(rel.rsplit('-').next().unwrap_or(&rel).to_string());
            } else {
                out.push(format!("{rel} {}", e.metadata().map_or(0, |m| m.len())));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, &mut v);
    v.sort();
    v
}

fn sorted_rows(html: &str) -> String {
    let re = regex::Regex::new(r"(?s)          <tr>.*?</tr>\n").expect("regex");
    let mut rows: Vec<&str> = re.find_iter(html).map(|m| m.as_str()).collect();
    rows.sort_unstable();
    let mut i = 0;
    re.replace_all(html, |_: &regex::Captures| {
        i += 1;
        rows[i - 1].to_string()
    })
    .into_owned()
}

fn report(path: &Path, root: &Path) -> Value {
    let text = std::fs::read_to_string(path)
        .expect("report.json")
        .replace(&root.display().to_string(), "ROOT");
    let mut v: Value = serde_json::from_str(&text).expect("json");
    for k in ["build_start_time", "gbs_version"] {
        v.as_object_mut().expect("object").remove(k);
    }
    // the order of the messages comes from a hash in depanneur
    if let Some(Value::Array(a)) = v.get_mut("expansion_details") {
        for x in a {
            if let Some(s) = x["error_info"].as_str() {
                // the alternatives of a choice are in hash order too
                let words = |m: &str| {
                    let mut w: Vec<&str> = m.split(' ').collect();
                    w.sort_unstable();
                    w.join(" ")
                };
                let owned: Vec<String> = s.split("<br>").map(words).collect();
                let mut l: Vec<&str> = owned.iter().map(String::as_str).collect();
                l.sort_unstable();
                x["error_info"] = Value::String(l.join("<br>"));
            }
        }
    }
    for k in ["build_details", "expansion_details", "export_details"] {
        if let Some(Value::Array(a)) = v.get_mut(k) {
            a.sort_by_key(|x| x["package_name"].as_str().unwrap_or("").to_string());
        }
    }
    v
}

fn sudo_lines(p: &Path, root: &Path, trees: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .replace(&root.display().to_string(), "ROOT")
        .replace(&trees.display().to_string(), "TREES")
        .lines()
        .map(str::to_string)
        .collect()
}

struct Case {
    name: &'static str,
    seed: u64,
    n: usize,
    flags: &'static [&'static str],
    fail: &'static str,
    /// Run once more on the same build root.
    again: bool,
    tweak: fn(&mut BuildRun),
    /// `--dryrun`: only the exit status is compared, and the port must not use sudo.
    dryrun: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "plain with a failure",
        seed: 3,
        n: 5,
        flags: &[],
        fail: "pkg2",
        again: false,
        tweak: |_| {},
        dryrun: false,
    },
    Case {
        name: "fail fast",
        seed: 3,
        n: 5,
        flags: &["--fail-fast"],
        fail: "pkg1",
        again: false,
        tweak: |r| r.fail_fast = true,
        dryrun: false,
    },
    Case {
        name: "second run skips built packages",
        seed: 7,
        n: 4,
        flags: &[],
        fail: "-none-",
        again: true,
        tweak: |_| {},
        dryrun: false,
    },
    Case {
        name: "second run with overwrite",
        seed: 7,
        n: 4,
        flags: &["--overwrite"],
        fail: "-none-",
        again: true,
        tweak: |r| r.overwrite = true,
        dryrun: false,
    },
    Case {
        name: "dry run",
        seed: 3,
        n: 5,
        flags: &["--dryrun"],
        fail: "-none-",
        again: false,
        tweak: |r| r.dryrun = true,
        dryrun: true,
    },
];

#[test]
fn build_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists()
        || !Path::new("/usr/bin/createrepo").exists()
        || !Path::new("/usr/share/depanneur/build-report.tmpl").exists()
    {
        eprintln!("skip: depanneur or createrepo not installed");
        return;
    }
    let Some((_, conf, repos)) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let (Some(rpm), Some(srpm)) = (
        sample(&["-name", "'*.x86_64.rpm'", "-size", "-120k"]),
        sample(&["-name", "'*.src.rpm'", "-size", "-300k"]),
    ) else {
        eprintln!("skip: no sample rpms");
        return;
    };
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let names = binary_names(&conf, &repos);
    for case in CASES {
        let tmp = tempfile::tempdir().expect("tmp");
        let t = tmp.path();
        let trees = t.join("trees");
        make_tree(&trees, &names, case.n, case.seed, false);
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
            &format!(
                "#!/bin/sh\n[ \"$1\" = -V ] && {{ echo \"gbs {}\"; exit 0; }}\nexec {} \"$@\"\n",
                env!("CARGO_PKG_VERSION"),
                env!("CARGO_BIN_EXE_gbs-rs")
            ),
        );
        let envs = |log: &Path| {
            vec![
                ("SUDO_LOG".to_string(), log.display().to_string()),
                ("FAIL_PKG".to_string(), case.fail.to_string()),
                ("RPM_SAMPLE".to_string(), rpm.display().to_string()),
                ("SRPM_SAMPLE".to_string(), srpm.display().to_string()),
            ]
        };
        let pb = t.join("perl/root");
        let rb = t.join("rust/root");
        let plog = t.join("perl/sudo.log");
        let rlog = t.join("rust/sudo.log");
        std::fs::create_dir_all(&pb).expect("mkdir");
        std::fs::create_dir_all(rlog.parent().expect("dir")).expect("mkdir");

        let mut statuses = (Vec::new(), Vec::new());
        for _ in 0..(1 + usize::from(case.again)) {
            let mut cmd = Command::new("/usr/bin/depanneur");
            cmd.current_dir(&trees)
                .env("TIZEN_BUILD_ROOT", &pb)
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
                .arg("--packaging-dir=packaging");
            for (k, v) in envs(&plog) {
                cmd.env(k, v);
            }
            cmd.args(case.flags);
            for r in &repos {
                cmd.arg(format!("--repository={}", r.display()));
            }
            let out = cmd.output().expect("depanneur");
            statuses.0.push(out.status.code());

            let mut r = BuildRun {
                build: BuildOptions {
                    arch: "x86_64".into(),
                    archpath: arch_policy("x86_64").expect("policy").join(":"),
                    dist: dist.clone(),
                    dist_configs: conf.parent().expect("dir").display().to_string(),
                    build_root: rb.clone(),
                    package_repos: repos.iter().map(|p| p.display().to_string()).collect(),
                    uid_gid: Some((id("-u"), id("-g"))).filter(|(u, g)| *u != 0 && *g != 0),
                    max_threads: 1,
                    online_cpus: online_cpus(),
                    rebuild_count: "1".into(),
                    style: "git".into(),
                    packaging_dir: "packaging".into(),
                    ..BuildOptions::default()
                },
                prepare: PrepareOptions {
                    commit: "HEAD".into(),
                    exe: Some(PathBuf::from(env!("CARGO_BIN_EXE_gbs-rs"))),
                    threads: 4,
                    ..PrepareOptions::default()
                },
                path: trees.display().to_string(),
                template_file: PathBuf::from("/usr/share/depanneur/build-report.tmpl"),
                depanneur_order: true,
                ..BuildRun::default()
            };
            (case.tweak)(&mut r);
            let fake = Arc::new(Fake {
                script: bin.join("sudo"),
                envs: envs(&rlog),
            });
            let got = run(&r, fake, &NoNet).unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let Outcome::Status(s) = got else {
                panic!("{}: unexpected {got:?}", case.name)
            };
            statuses.1.push(Some(s));
        }
        assert_eq!(statuses.1, statuses.0, "{}: exit status", case.name);
        if case.dryrun {
            assert!(
                sudo_lines(&rlog, &rb, &trees).is_empty(),
                "{}: the port used sudo",
                case.name
            );
            continue;
        }

        assert_eq!(
            sudo_lines(&rlog, &rb, &trees),
            sudo_lines(&plog, &pb, &trees),
            "{}: privileged commands",
            case.name
        );
        let pl = pb.join(format!("local/repos/{dist}/x86_64"));
        let rs = rb.join(format!("local/repos/{dist}/x86_64"));
        assert_eq!(listing(&rs), listing(&pl), "{}: repository tree", case.name);
        assert_eq!(
            report(&rs.join("report.json"), &rb),
            report(&pl.join("report.json"), &pb),
            "{}: report.json",
            case.name
        );
        let html = |d: &Path, root: &Path| {
            sorted_rows(
                &std::fs::read_to_string(d.join("index.html"))
                    .expect("html")
                    .replace(&root.display().to_string(), "ROOT"),
            )
        };
        // the error texts are compared through report.json
        let strip_time = |s: String| {
            let s = regex::Regex::new(r"\d{4}-\d\d-\d\d \d\d:\d\d [+-]\d{4}")
                .expect("regex")
                .replace_all(&s, "TIME")
                .into_owned();
            regex::Regex::new(r"<font color=blue>.*?</font>")
                .expect("regex")
                .replace_all(&s, "<font color=blue>E</font>")
                .into_owned()
        };
        assert_eq!(
            strip_time(html(&rs, &rb)),
            strip_time(html(&pl, &pb)),
            "{}: index.html",
            case.name
        );
    }
}
