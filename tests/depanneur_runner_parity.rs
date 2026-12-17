//! A whole package through the runner against the real depanneur: the
//! privileged commands (build, mounts, unmounts, repository handling) must be
//! the same, in the same order.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildcmd::{online_cpus, BuildOptions, Job};
use gbs_rs::depanneur::results::{Shared, Sudo};
use gbs_rs::depanneur::runner::{worker, Env, SudoKeepalive};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;
use common::{git, sample, setup, Fake, FAKE_SUDO};

fn make_pkg(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("packaging")).expect("mkdir");
    std::fs::write(
        dir.join(format!("packaging/{name}.spec")),
        format!("Name: {name}\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nSource0: {name}-1.tar.gz\n%description\nd\n"),
    )
    .expect("spec");
    std::fs::write(dir.join("packaging").join(format!("{name}-1.tar.gz")), b"x").expect("src");
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

fn normalize(log: &Path, roots: &[(&Path, &str)]) -> Vec<String> {
    let mut text = std::fs::read_to_string(log).unwrap_or_default();
    for (p, name) in roots {
        text = text.replace(&p.display().to_string(), name);
    }
    text.lines().map(str::to_string).collect()
}

struct Case {
    name: &'static str,
    pkg: &'static str,
    flags: &'static [&'static str],
    tweak: fn(&mut BuildOptions),
}

const CASES: &[Case] = &[
    Case {
        name: "plain build",
        pkg: "alpha",
        flags: &[],
        tweak: |_| {},
    },
    Case {
        name: "incremental",
        pkg: "alpha",
        flags: &["--incremental"],
        tweak: |o| o.incremental = true,
    },
    Case {
        name: "not-export-source",
        pkg: "linux-kernel",
        flags: &["--not-export-source"],
        tweak: |o| o.not_export_source = true,
    },
];

#[test]
fn runner_matches_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() || !Path::new("/usr/bin/createrepo").exists() {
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
    for case in CASES {
        let tmp = tempfile::tempdir().expect("tmp");
        let t = tmp.path();
        let trees = t.join("trees");
        let dir = make_pkg(&trees, case.pkg);
        let script = t.join("fakebin/sudo");
        std::fs::create_dir_all(script.parent().expect("dir")).expect("mkdir");
        std::fs::write(&script, FAKE_SUDO).expect("fake");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let envs = |log: &Path| {
            vec![
                ("SUDO_LOG".to_string(), log.display().to_string()),
                ("FAIL_PKG".to_string(), "-none-".to_string()),
                ("RPM_SAMPLE".to_string(), rpm.display().to_string()),
                ("SRPM_SAMPLE".to_string(), srpm.display().to_string()),
            ]
        };

        let pb = t.join("perl/root");
        let plog = t.join("perl/sudo.log");
        std::fs::create_dir_all(&pb).expect("mkdir");
        let mut cmd = Command::new("/usr/bin/depanneur");
        cmd.current_dir(&dir)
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
            .arg(format!("--path={}", dir.display()))
            .arg("--style=git")
            .arg("--packaging-dir=packaging");
        for (k, v) in envs(&plog) {
            cmd.env(k, v);
        }
        for r in &repos {
            cmd.arg(format!("--repository={}", r.display()));
        }
        cmd.args(case.flags);
        let out = cmd.output().expect("depanneur");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}: {}",
            case.name,
            String::from_utf8_lossy(&out.stdout)
        );

        // the port
        let rb = t.join("rust/root");
        let rlog = t.join("rust/sudo.log");
        std::fs::create_dir_all(rlog.parent().expect("dir")).expect("mkdir");
        let mut o = BuildOptions {
            arch: "x86_64".into(),
            archpath: arch_policy("x86_64").expect("policy").join(":"),
            dist: dist.clone(),
            dist_configs: conf.parent().expect("dir").display().to_string(),
            build_root: rb.clone(),
            package_repos: repos.iter().map(|r| r.display().to_string()).collect(),
            uid_gid: Some((id("-u"), id("-g"))).filter(|(u, g)| *u != 0 && *g != 0),
            max_threads: 1,
            online_cpus: online_cpus(),
            rebuild_count: "1".into(),
            style: "git".into(),
            packaging_dir: "packaging".into(),
            ..BuildOptions::default()
        };
        (case.tweak)(&mut o);
        let repo_arch = rb.join(format!("local/repos/{dist}/x86_64"));
        for d in ["RPMS", "SRPMS", "logs/success", "logs/fail"] {
            std::fs::create_dir_all(repo_arch.join(d)).expect("mkdir");
        }
        let fake: Arc<dyn Sudo> = Arc::new(Fake {
            script: script.clone(),
            envs: envs(&rlog),
        });
        let _keep = SudoKeepalive::start(
            Arc::clone(&fake),
            Duration::from_secs(3600),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("keepalive");
        let job = Job {
            name: case.pkg.into(),
            version: "1".into(),
            release: "1".into(),
            filename: dir
                .join(format!("packaging/{}.spec", case.pkg))
                .display()
                .to_string(),
            in_not_export_list: case.pkg == "linux-kernel",
            source: Some(format!("{}-1.tar.gz", case.pkg)),
            project_base_path: dir.display().to_string(),
            ..Job::default()
        };
        let shared = Mutex::new(Shared::default());
        let cleaned = Mutex::new(Vec::new());
        let term = AtomicBool::new(false);
        let env = Env {
            options: &o,
            sudo: fake.as_ref(),
            shared: &shared,
            term: &term,
            cleaned: &cleaned,
            prompt: &|| {},
            in_container: gbs_rs::depanneur::mounts::in_container(),
        };
        // the source of a normal build is exported first, like depanneur does
        if case.flags.is_empty() {
            let src = rb.join(format!("local/sources/{dist}/{}-1-1", case.pkg));
            std::fs::create_dir_all(&src).expect("mkdir");
        }
        assert_eq!(worker(&env, &job, 0), 0, "{}", case.name);

        let roots: [(&Path, &str); 2] = [(&pb, "ROOT"), (&rb, "ROOT")];
        let want = normalize(&plog, &roots[..1]);
        let got = normalize(&rlog, &roots[1..]);
        // the export step of depanneur is not part of the runner
        let strip = |v: Vec<String>| -> Vec<String> {
            v.into_iter()
                .map(|l| l.replace(&trees.display().to_string(), "TREES"))
                .collect()
        };
        assert_eq!(
            strip(got),
            strip(want),
            "{}: privileged commands",
            case.name
        );
    }
}

fn id(flag: &str) -> u32 {
    let o = Command::new("id").arg(flag).output().expect("id");
    String::from_utf8_lossy(&o.stdout)
        .trim()
        .parse()
        .expect("number")
}
