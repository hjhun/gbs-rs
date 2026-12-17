//! The `build` command lines of depanneur's `build_package`, compared with
//! the real depanneur run against a fake `sudo` that records its arguments.
use gbs_rs::depanneur::arch_policy;
use gbs_rs::depanneur::buildcmd::{build_invocation, online_cpus, BuildOptions, Job, VmOptions};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Setup {
    conf_dir: PathBuf,
    dist: String,
    repos: Vec<String>,
}

fn setup() -> Option<Setup> {
    let home = std::env::var("HOME").ok()?;
    let base = Path::new(&home).join("GBS-ROOT-6/local");
    let conf_dir = base.join("BUILD-ROOTS/scratch.x86_64.0");
    let dist = "tizen_10_1_emulator".to_string();
    let mut repos: Vec<String> = std::fs::read_dir(base.join("cache"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("repodata/repomd.xml").exists())
        .map(|p| p.display().to_string())
        .collect();
    repos.sort();
    (conf_dir.join(format!("{dist}.conf")).exists() && !repos.is_empty()).then_some(Setup {
        conf_dir,
        dist,
        repos,
    })
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .expect("git");
    assert!(st.success());
}

fn make_tree(root: &Path, pkg: &str, skipsrcrpm: bool) -> PathBuf {
    let dir = root.join(pkg);
    std::fs::create_dir_all(dir.join("packaging")).expect("mkdir");
    let extra = if skipsrcrpm {
        "%define skipsrcrpm 1\n"
    } else {
        ""
    };
    std::fs::write(
        dir.join(format!("packaging/{pkg}.spec")),
        format!(
            "{extra}Name: {pkg}\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\n%description\nd\n"
        ),
    )
    .expect("spec");
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

fn id(flag: &str) -> u32 {
    let o = Command::new("id").arg(flag).output().expect("id");
    String::from_utf8_lossy(&o.stdout)
        .trim()
        .parse()
        .expect("number")
}

/// Every `sudo /usr/bin/build ...` the fake sudo saw, as argument lists.
fn perl_builds(s: &Setup, tree: &Path, build_root: &Path, flags: &[&str]) -> Vec<Vec<String>> {
    let tmp = build_root.parent().expect("parent");
    let bin = tmp.join("fakebin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let log = tmp.join("sudo.log");
    let fake = bin.join("sudo");
    std::fs::write(
        &fake,
        "#!/bin/bash\nprintf 'SUDO' >> \"$SUDO_LOG\"\nfor a in \"$@\"; do printf ' [%s]' \"$a\" >> \"$SUDO_LOG\"; done\necho >> \"$SUDO_LOG\"\nexit 0\n",
    )
    .expect("fake");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let scratch = build_root.join("local/BUILD-ROOTS/scratch.x86_64.0");
    std::fs::create_dir_all(&scratch).expect("scratch");
    let conf = format!("{}.conf", s.dist);
    std::fs::copy(s.conf_dir.join(&conf), scratch.join(&conf)).expect("conf");
    std::fs::write(scratch.join(".guessed_dist"), format!("/x/{conf}\n")).expect("guess");
    let mut cmd = Command::new("/usr/bin/depanneur");
    cmd.current_dir(tree)
        .env("SUDO_LOG", &log)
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
        .arg(format!("--dist={}", s.dist))
        .arg(format!("--configdir={}", s.conf_dir.display()))
        .arg(format!("--path={}", tree.display()))
        .arg("--style=git")
        .arg("--packaging-dir=packaging");
    for r in &s.repos {
        cmd.arg(format!("--repository={r}"));
    }
    cmd.args(flags);
    let out = cmd.output().expect("depanneur");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let log_text = std::fs::read_to_string(&log).unwrap_or_default();
    let mut builds = Vec::new();
    for line in log_text.lines() {
        let Some(rest) = line.strip_prefix("SUDO [") else {
            continue;
        };
        let words: Vec<String> = rest
            .strip_suffix(']')
            .unwrap_or(rest)
            .split("] [")
            .map(str::to_string)
            .collect();
        if words.first().is_some_and(|w| w == "/usr/bin/build") {
            builds.push(words);
        }
    }
    assert!(!builds.is_empty(), "no build command seen: {text}");
    builds
}

struct Case {
    name: &'static str,
    flags: &'static [&'static str],
    skipsrcrpm: bool,
    pkg: &'static str,
    tweak: fn(&mut BuildOptions),
}

fn nothing(_: &mut BuildOptions) {}

const CASES: &[Case] = &[
    Case {
        name: "not-export-source",
        flags: &["--not-export-source"],
        skipsrcrpm: false,
        pkg: "linux-kernel",
        tweak: |o| o.not_export_source = true,
    },
    Case {
        name: "defaults",
        flags: &[],
        skipsrcrpm: false,
        pkg: "foo",
        tweak: nothing,
    },
    Case {
        name: "many flags",
        flags: &[
            "--clean",
            "--keep-packs",
            "--use-higher-deps",
            "--ccache",
            "--pkg-ccache=/pc",
            "--icecream=5",
            "--baselibs",
            "--extra-packs=a,b",
            "--define=x 1",
            "--define=y 2",
            "--release=7",
            "--nocumulate",
            "--disable-debuginfo",
            "--skip-srcrpm",
        ],
        skipsrcrpm: false,
        pkg: "foo",
        tweak: |o| {
            o.clean = true;
            o.keep_packs = true;
            o.use_higher_deps = true;
            o.ccache = true;
            o.pkg_ccache = "/pc".into();
            o.icecream = "5".into();
            o.create_baselibs = true;
            o.extra_packs = "a,b".into();
            o.defines = vec!["x 1".into(), "y 2".into()];
            o.release_tag = "7".into();
            o.nocumulate = true;
            o.disable_debuginfo = true;
            o.skip_srcrpm = true;
        },
    },
    Case {
        name: "kvm",
        flags: &[
            "--vm-type=kvm",
            "--vm-memory=1024",
            "--vm-disk=9",
            "--vm-diskfilesystem=ext4",
            "--vm-initrd=/i",
            "--vm-kernel=/k",
            "--vm-swap=3",
            "--failures-to-rebuild=a b",
            "--rebuild-count=2",
        ],
        skipsrcrpm: false,
        pkg: "foo",
        tweak: |o| {
            o.vm = VmOptions {
                kind: "kvm".into(),
                memory: "1024".into(),
                swap: "3".into(),
                disk: "9".into(),
                disk_filesystem: "ext4".into(),
                initrd: "/i".into(),
                kernel: "/k".into(),
            };
            o.failures_to_rebuild = "a b".into();
            o.rebuild_count = "2".into();
        },
    },
    Case {
        name: "threads, noinit, clean-once",
        flags: &["--threads=2", "--noinit", "--clean-once"],
        skipsrcrpm: false,
        pkg: "foo",
        tweak: |o| {
            o.max_threads = 2;
            o.noinit = true;
            o.dist_configs = format!("{}.0", o.scratch_dir().display());
            o.cleanonce = true;
        },
    },
    Case {
        name: "skipsrcrpm macro",
        flags: &[],
        skipsrcrpm: true,
        pkg: "foo",
        tweak: nothing,
    },
    Case {
        name: "incremental",
        flags: &["--incremental", "--no-configure"],
        skipsrcrpm: false,
        pkg: "foo",
        tweak: |o| {
            o.incremental = true;
            o.run_configure = true;
        },
    },
];

#[test]
fn build_commands_match_depanneur() {
    if !Path::new("/usr/bin/depanneur").exists() {
        eprintln!("skip: depanneur not installed");
        return;
    }
    let Some(s) = setup() else {
        eprintln!("skip: no GBS build root with cached repositories");
        return;
    };
    let archs = arch_policy("x86_64").expect("policy").join(":");
    for case in CASES {
        let tmp = tempfile::tempdir().expect("tmp");
        let tree = make_tree(&tmp.path().join("trees"), case.pkg, case.skipsrcrpm);
        let build_root = tmp.path().join("root");
        let want = perl_builds(&s, &tree, &build_root, case.flags);
        let mut o = BuildOptions {
            arch: "x86_64".into(),
            archpath: archs.clone(),
            dist: s.dist.clone(),
            dist_configs: s.conf_dir.display().to_string(),
            build_root: build_root.clone(),
            package_repos: s.repos.clone(),
            uid_gid: Some((id("-u"), id("-g"))).filter(|(u, g)| *u != 0 && *g != 0),
            max_threads: 1,
            online_cpus: online_cpus(),
            rebuild_count: "1".into(),
            style: "git".into(),
            ..BuildOptions::default()
        };
        (case.tweak)(&mut o);
        let job = Job {
            name: case.pkg.into(),
            version: "1".into(),
            release: "1".into(),
            filename: tree
                .join(format!("packaging/{}.spec", case.pkg))
                .display()
                .to_string(),
            skipsrcrpm: case.skipsrcrpm,
            in_not_export_list: case.pkg == "linux-kernel",
            ..Job::default()
        };
        let got = build_invocation(&o, &job, 0, &mut Vec::new());
        let mut got_all: Vec<Vec<String>> = got.pre.into_iter().collect();
        got_all.push(got.main);
        assert_eq!(got_all, want, "case: {}", case.name);
    }
}
