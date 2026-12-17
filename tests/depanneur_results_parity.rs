//! What happens after a build (rpm collection, logs, repository refresh and
//! reports) against the real depanneur, with a fake `sudo` that makes the
//! build produce files and runs the other privileged commands as the user.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildcmd::{build_invocation, online_cpus, BuildOptions, Job};
use gbs_rs::depanneur::report::{build_report, update_repo, ReportInput};
use gbs_rs::depanneur::results::{finish_package, Shared, Sudo};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

mod common;
use common::{git, sample, setup, Fake, FAKE_SUDO};

fn make_pkg(root: &Path, name: &str, breq: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("packaging")).expect("mkdir");
    std::fs::write(
        dir.join(format!("packaging/{name}.spec")),
        format!(
            "Name: {name}\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\n{breq}%description\nd\n"
        ),
    )
    .expect("spec");
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

/// Files below `dir` with their sizes; directories end with a slash.
fn listing(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let mut es: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        es.sort_by_key(std::fs::DirEntry::file_name);
        for e in es {
            let rel = e
                .path()
                .strip_prefix(base)
                .expect("prefix")
                .display()
                .to_string();
            if e.path().is_dir() {
                out.push(format!("{rel}/"));
                walk(base, &e.path(), out);
            } else {
                let len = e.metadata().map_or(0, |m| m.len());
                // repodata names carry checksums and times
                if rel == "report.json" {
                    out.push(rel);
                } else if rel.starts_with("repodata/") {
                    out.push(rel.rsplit('-').next().unwrap_or(&rel).to_string());
                } else {
                    out.push(format!("{rel} {len}"));
                }
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, &mut v);
    v.sort();
    v
}

/// depanneur lists packages in hash order; sort the table rows.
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

fn sorted_report(path: &Path) -> Value {
    let mut v: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("report.json")).expect("json");
    if let Some(Value::Array(a)) = v.get_mut("build_details") {
        a.sort_by_key(|x| x["package_name"].as_str().unwrap_or("").to_string());
    }
    v
}

fn scenario(flags: &[&str], skip_srcrpm: bool, bad: bool) {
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
    let tmp = tempfile::tempdir().expect("tmp");
    let t = tmp.path();
    let trees = t.join("trees");
    let dirs: Vec<(String, PathBuf)> = ["alpha", "bravo", "charlie"]
        .iter()
        .map(|n| ((*n).to_string(), make_pkg(&trees, n, "")))
        .collect();

    let bad_dir = bad.then(|| make_pkg(&trees, "delta", "BuildRequires: no-such-package-xyz\n"));
    let script = t.join("fakebin/sudo");
    std::fs::create_dir_all(script.parent().expect("dir")).expect("mkdir");
    std::fs::write(&script, FAKE_SUDO).expect("fake");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let envs = |log: &Path| {
        vec![
            ("SUDO_LOG".to_string(), log.display().to_string()),
            ("FAIL_PKG".to_string(), "bravo".to_string()),
            ("RPM_SAMPLE".to_string(), rpm.display().to_string()),
            ("SRPM_SAMPLE".to_string(), srpm.display().to_string()),
        ]
    };

    // the real thing
    let pb = t.join("perl/root");
    let plog = t.join("perl/sudo.log");
    std::fs::create_dir_all(&pb).expect("mkdir");
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let mut cmd = Command::new("/usr/bin/depanneur");
    cmd.current_dir(&trees)
        .env("TIZEN_BUILD_ROOT", &pb)
        .env(
            "PATH",
            format!(
                "{}:{}",
                script.parent().expect("dir").display(),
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
    cmd.args(flags);
    for r in &repos {
        cmd.arg(format!("--repository={}", r.display()));
    }
    let perl_out = cmd.output().expect("depanneur");
    assert_eq!(perl_out.status.code(), Some(1), "one package fails: exit 1");

    // the port
    let rb = t.join("rust/root");
    let rlog = t.join("rust/sudo.log");
    std::fs::create_dir_all(rlog.parent().expect("dir")).expect("mkdir");
    let fake = Fake {
        script: script.clone(),
        envs: envs(&rlog),
    };
    let o = BuildOptions {
        arch: "x86_64".into(),
        archpath: arch_policy("x86_64").expect("policy").join(":"),
        dist: dist.clone(),
        dist_configs: conf.parent().expect("dir").display().to_string(),
        build_root: rb.clone(),
        package_repos: repos.iter().map(|r| r.display().to_string()).collect(),
        uid_gid: None,
        skip_srcrpm,
        max_threads: 1,
        online_cpus: online_cpus(),
        rebuild_count: "1".into(),
        style: "git".into(),
        ..BuildOptions::default()
    };
    let repo_arch = rb.join(format!("local/repos/{dist}/x86_64"));
    for d in ["RPMS", "SRPMS", "logs/success", "logs/fail"] {
        if skip_srcrpm && d == "SRPMS" {
            continue;
        }
        std::fs::create_dir_all(repo_arch.join(d)).expect("mkdir");
    }
    let shared = Mutex::new(Shared::default());
    let mut cleaned = Vec::new();
    for (name, dir) in &dirs {
        let job = Job {
            name: name.clone(),
            version: "1".into(),
            release: "1".into(),
            filename: dir
                .join(format!("packaging/{name}.spec"))
                .display()
                .to_string(),
            ..Job::default()
        };
        let inv = build_invocation(&o, &job, 0, &mut cleaned);
        let ret = fake.run(&inv.main);
        let st = finish_package(&o, &job, &inv, ret, &fake, &shared);
        assert_eq!(st, i32::from(name == "bravo"), "{name}");
    }
    let built = shared.lock().expect("lock").packages_built;
    update_repo(&o, built).expect("update_repo");
    let perl_json = sorted_report(&pb.join(format!("local/repos/{dist}/x86_64/report.json")));
    let mut to_build: BTreeMap<String, String> = dirs
        .iter()
        .map(|(n, d)| (n.clone(), d.display().to_string()))
        .collect();
    let mut expansion_errors = BTreeMap::new();
    if let Some(d) = &bad_dir {
        to_build.insert("delta".into(), d.display().to_string());
        let msgs = perl_json["expansion_details"][0]["error_info"]
            .as_str()
            .expect("expansion error in the Perl report");
        expansion_errors.insert(
            "delta".to_string(),
            msgs.split("<br>").map(str::to_string).collect::<Vec<_>>(),
        );
    }
    let input = ReportInput {
        start_time: perl_json["build_start_time"].as_str().unwrap_or("").into(),
        gbs_version: perl_json["gbs_version"].as_str().unwrap_or("").into(),
        to_build,
        expansion_errors,
        ..ReportInput::default()
    };
    let status = build_report(
        &o,
        &input,
        &shared.lock().expect("lock"),
        Path::new("/usr/share/depanneur/build-report.tmpl"),
    );
    assert_eq!(status, 1);

    // the same files
    let pl = pb.join(format!("local/repos/{dist}/x86_64"));
    assert_eq!(listing(&repo_arch), listing(&pl), "repository tree");
    assert_eq!(
        sorted_rows(&std::fs::read_to_string(repo_arch.join("index.html")).expect("html")),
        sorted_rows(
            &std::fs::read_to_string(pl.join("index.html"))
                .expect("html")
                .replace(&pb.display().to_string(), &rb.display().to_string())
        ),
        "index.html"
    );
    let rust_json = sorted_report(&repo_arch.join("report.json"));
    let want = serde_json::from_str::<Value>(
        &serde_json::to_string(&perl_json)
            .expect("json")
            .replace(&pb.display().to_string(), &rb.display().to_string()),
    )
    .expect("json");
    assert_eq!(rust_json, want, "report.json");

    // the same privileged commands after each build
    let norm = |p: &Path, root: &Path| -> Vec<String> {
        std::fs::read_to_string(p)
            .unwrap_or_default()
            .replace(&root.display().to_string(), "ROOT")
            .lines()
            .filter(|l| {
                ["/usr/bin/build", "/bin/cp", "chroot", "/bin/mv", "ln "]
                    .iter()
                    .any(|k| l.starts_with(&format!("SUDO [{}", k.trim_end())))
            })
            .map(|l| {
                // the build line is covered by the build parity test
                if l.starts_with("SUDO [/usr/bin/build]") {
                    "SUDO [/usr/bin/build]".to_string()
                } else {
                    l.to_string()
                }
            })
            .collect()
    };
    assert_eq!(norm(&rlog, &rb), norm(&plog, &pb), "sudo commands");
}

#[test]
fn results_match_depanneur() {
    scenario(&[], false, false);
}

#[test]
fn results_without_source_rpms_match_depanneur() {
    scenario(&["--skip-srcrpm"], true, false);
}

#[test]
fn expansion_errors_are_reported_like_depanneur() {
    scenario(&[], false, true);
}
