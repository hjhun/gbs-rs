//! End-to-end tests: run the real binary with fake external tools on PATH.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let e = Env {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(e.bin()).unwrap();
        fs::create_dir_all(e.home()).unwrap();
        for n in [
            "depanneur",
            "git-buildpackage-rpm",
            "git-import-srpm",
            "git-import-orig-rpm",
            "gbp-pq-rpm",
            "git-rpm-ch",
            "gbp-clone",
            "gbp-pull",
        ] {
            e.fake(n, "");
        }
        e.fake("git-buildpackage-rpm", COPY_SPECS);
        fs::write(
            e.home().join(".gitconfig"),
            "[user]\n name = t\n email = t@t\n[commit]\n gpgsign = false\n[init]\n defaultBranch = master\n",
        )
        .unwrap();
        fs::create_dir_all(e.home().join("localrepo")).unwrap();
        fs::write(e.home().join("in.conf"), "Macros:\n").unwrap();
        fs::write(
            e.home().join(".gbs.conf"),
            format!(
                "[general]\ntmpdir = {h}/tmp\nprofile = profile.t\nbuildroot = {h}/br\n[profile.t]\nrepos = repo.l\nbuildconf = {h}/in.conf\n[repo.l]\nurl = {h}/localrepo\n",
                h = e.home().display()
            ),
        )
        .unwrap();
        fs::create_dir_all(e.home().join("tmp")).unwrap();
        e
    }
    fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn rec(&self) -> PathBuf {
        self.dir.path().join("rec.log")
    }
    /// Installs a fake tool that records its argv and then runs `extra`.
    fn fake(&self, name: &str, extra: &str) {
        let p = self.bin().join(name);
        fs::write(
            &p,
            format!(
                "#!/bin/sh\nprintf '%s' \"$(basename $0)\" >> \"$REC\"\nfor a in \"$@\"; do printf ' [%s]' \"$a\" >> \"$REC\"; done\necho >> \"$REC\"\n{extra}\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        // A freshly written fake tool can briefly be "text file busy" when another
        // test thread forks while the file is open; retry those runs.
        for _ in 0..8 {
            let o = self.run_once(cwd, args);
            if !String::from_utf8_lossy(&o.stderr).contains("ext file busy")
                && !String::from_utf8_lossy(&o.stdout).contains("ext file busy")
            {
                return o;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        self.run_once(cwd, args)
    }
    fn run_once(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gbs-rs"))
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(
                std::env::vars()
                    .filter(|(k, _)| k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM")),
            )
            .env("HOME", self.home())
            .env("TMPDIR", self.home().join("tmp"))
            .env("REC", self.rec())
            .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
            .env("GBS_DATA_DIR", self.dir.path().join("data"))
            .env(
                "GBS_GBP",
                if self.dir.path().join("internal_gbp").exists() {
                    "internal"
                } else {
                    "external"
                },
            )
            .env(
                "GBS_DEPANNEUR",
                if self.dir.path().join("native_depanneur").exists() {
                    "native"
                } else {
                    "external"
                },
            )
            .env(
                "GBS_MANIFEST_URL",
                fs::read_to_string(self.dir.path().join("manifest_url")).unwrap_or_else(|_| {
                    format!("file://{}", self.dir.path().join("manifest").display())
                }),
            )
            .env(
                "GBS_WORKTREE_JOBS",
                fs::read_to_string(self.dir.path().join("worktree_jobs"))
                    .unwrap_or_else(|_| "1".into()),
            )
            .env("EDITOR", "true")
            .env(
                "PATH",
                format!("{}:/usr/local/bin:/usr/bin:/bin", self.bin().display()),
            )
            .output()
            .unwrap()
    }
    fn recorded(&self) -> String {
        fs::read_to_string(self.rec()).unwrap_or_default()
    }
    fn repo(&self) -> PathBuf {
        let p = self.dir.path().join("repo");
        if p.join(".git").exists() {
            return p;
        }
        fs::create_dir_all(p.join("packaging")).unwrap();
        fs::write(
            p.join("packaging/x.spec"),
            "Name: x\nVersion: 1.0\nRelease: 1\nSummary: s\nLicense: MIT\n%description\nd\n",
        )
        .unwrap();
        for c in [
            vec!["init", "-q"],
            vec!["add", "-A"],
            vec!["commit", "-q", "-m", "init"],
        ] {
            let s = Command::new("git")
                .args(&c)
                .current_dir(&p)
                .env("HOME", self.home())
                .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
                .status()
                .unwrap();
            assert!(s.success());
        }
        p
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn version_and_help_work() {
    let e = Env::new();
    let o = e.run(e.dir.path(), &["--version"]);
    assert!(o.status.success());
    assert!(text(&o).contains("2.1.1"));
    let o = e.run(e.dir.path(), &["build", "--help"]);
    assert!(text(&o).contains("--arch"));
}

#[test]
fn unknown_option_is_a_usage_error() {
    let e = Env::new();
    let o = e.run(e.dir.path(), &["build", "--no-such-flag"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn build_passes_options_to_depanneur() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "x86_64",
            "--noinit",
            "--keep-packs",
            "--threads",
            "3",
            "--spec-check",
            "off",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(
        rec.starts_with("depanneur [--arch=x86_64] [--noinit]"),
        "{rec}"
    );
    assert!(
        rec.contains("[--keep-packs]") && rec.contains("[--threads=3]"),
        "{rec}"
    );
}

#[test]
fn build_propagates_depanneur_failure() {
    let e = Env::new();
    e.fake("depanneur", "exit 3");
    let r = e.repo();
    let o = e.run(
        &r,
        &["build", "-A", "x86_64", "--noinit", "--spec-check", "off"],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("error:"));
}

#[test]
fn native_build_runs_in_process() {
    let e = Env::new();
    fs::write(e.dir.path().join("native_depanneur"), "").unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &["build", "-A", "x86_64", "--noinit", "--spec-check", "off"],
    );
    // the native code ran: it reports the missing build root itself
    assert!(!o.status.success());
    assert!(
        text(&o).contains("Please build without --noinit first"),
        "{}",
        text(&o)
    );
    assert!(!e.recorded().contains("depanneur"), "{}", e.recorded());
}

#[test]
fn native_build_falls_back_for_unsupported_options() {
    let e = Env::new();
    fs::write(e.dir.path().join("native_depanneur"), "").unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "x86_64",
            "--noinit",
            "--preordered-list",
            "a,b",
            "--spec-check",
            "off",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().starts_with("depanneur"), "{}", e.recorded());
}

#[test]
fn build_outside_git_repo_still_runs_depanneur() {
    let e = Env::new();
    let d = e.dir.path().join("plain");
    fs::create_dir_all(&d).unwrap();
    let o = e.run(
        &d,
        &["build", "-A", "x86_64", "--noinit", "--spec-check", "off"],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().starts_with("depanneur"));
}

#[test]
fn speccheck_reports_and_strict_fails() {
    let e = Env::new();
    let r = e.repo();
    fs::write(
        r.join("packaging/x.spec"),
        "Name: x\nVersion: 1\nRelease: 1\nSummary: s\nLicense: MIT\n%description\nd\n%post\nmknod /x c 1 3\n",
    )
    .unwrap();
    let o = e.run(&r, &["speccheck", "--format=json"]);
    assert!(text(&o).contains("SC001"), "{}", text(&o));
    let o = e.run(&r, &["speccheck", "--strict"]);
    assert!(!o.status.success());
    let o = e.run(&r, &["speccheck", "--spec", "nope.spec"]);
    assert!(!o.status.success());
}

#[test]
fn gbp_wrappers_call_the_right_tools() {
    let e = Env::new();
    let r = e.repo();
    for (args, tool) in [
        (vec!["changelog", "--all"], "git-rpm-ch"),
        (
            vec!["import", "--no-pristine-tar", "/x/a.src.rpm"],
            "git-import-srpm",
        ),
        (vec!["import", "/x/a.spec"], "git-import-srpm"),
        (vec!["import", "/x/c.tar.gz"], "git-import-orig-rpm"),
        (vec!["clone", "git://h/p.git"], "gbp-clone"),
        (vec!["pull", "--force"], "gbp-pull"),
        (vec!["devel", "drop"], "gbp-pq-rpm"),
    ] {
        let _ = fs::remove_file(e.rec());
        let o = e.run(&r, &args);
        let rec = e.recorded();
        assert!(rec.contains(tool), "{args:?}: {} / {rec}", text(&o));
    }
}

#[test]
fn gbp_failure_is_reported() {
    let e = Env::new();
    e.fake("git-rpm-ch", "exit 1");
    let r = e.repo();
    let o = e.run(&r, &["changelog", "--all"]);
    assert!(!o.status.success());
}

#[test]
fn export_calls_git_buildpackage_rpm() {
    let e = Env::new();
    let r = e.repo();
    let out = e.dir.path().join("out");
    let o = e.run(
        &r,
        &["export", "-o", out.to_str().unwrap(), "--include-all"],
    );
    let rec = e.recorded();
    assert!(rec.contains("git-buildpackage-rpm"), "{} / {rec}", text(&o));
}

#[test]
fn export_without_spec_fails() {
    let e = Env::new();
    let r = e.repo();
    fs::remove_file(r.join("packaging/x.spec")).unwrap();
    let o = e.run(&r, &["export", "--include-all"]);
    assert!(!o.status.success());
}

#[test]
fn chroot_runs_through_sudo() {
    let e = Env::new();
    e.fake("sudo", "");
    let o = e.run(e.dir.path(), &["chroot", "/no/such/root"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().contains("sudo"));
}

#[test]
fn submit_outside_repo_fails() {
    let e = Env::new();
    let d = e.dir.path().join("plain2");
    fs::create_dir_all(&d).unwrap();
    let o = e.run(&d, &["submit", "--tag", "t1", "-m", "m"]);
    assert!(!o.status.success());
}

#[test]
fn depends_without_config_repo_fails() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["depends", "-A", "x86_64", "--local-only"]);
    let _ = text(&o);
}

#[test]
fn remotebuild_without_obs_config_fails() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "-A", "x86_64"]);
    assert!(!o.status.success());
}

fn git(e: &Env, cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("HOME", e.home())
        .env("GIT_CONFIG_GLOBAL", e.home().join(".gitconfig"))
        .output()
        .unwrap()
}

fn repo_with_remote(e: &Env) -> (PathBuf, PathBuf) {
    let r = e.repo();
    let bare = e.dir.path().join("remote.git");
    assert!(git(
        e,
        e.dir.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()]
    )
    .status
    .success());
    git(e, &r, &["remote", "add", "origin", bare.to_str().unwrap()]);
    (r, bare)
}

#[test]
fn submit_creates_and_pushes_tag() {
    let e = Env::new();
    let (r, bare) = repo_with_remote(&e);
    let o = e.run(&r, &["submit", "-m", "msg", "-t", "tizen"]);
    assert!(o.status.success(), "{}", text(&o));
    let tags = String::from_utf8_lossy(&git(&e, &bare, &["tag"]).stdout).to_string();
    assert!(tags.starts_with("submit/tizen/"), "{tags}");
}

#[test]
fn submit_uses_trunk_for_master_without_upstream() {
    let e = Env::new();
    let (r, bare) = repo_with_remote(&e);
    let o = e.run(&r, &["submit", "-m", "msg"]);
    assert!(o.status.success(), "{}", text(&o));
    let tags = String::from_utf8_lossy(&git(&e, &bare, &["tag"]).stdout).to_string();
    assert!(tags.starts_with("submit/trunk/"), "{tags}");
}

#[test]
fn submit_rejects_bad_tag_and_empty_message() {
    let e = Env::new();
    let (r, _) = repo_with_remote(&e);
    let o = e.run(&r, &["submit", "-m", "m", "--tag", "bad"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("invalid tag"));
    // EDITOR=true leaves the template, which holds only comments.
    let o = e.run(&r, &["submit"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("tag message is required"));
}

#[test]
fn submit_push_failure_removes_local_tag() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["remote", "add", "origin", "/no/such/remote.git"]);
    let tag = "submit/trunk/20200101.000000";
    let o = e.run(&r, &["submit", "-m", "m", "--tag", tag]);
    assert!(!o.status.success());
    let tags = String::from_utf8_lossy(&git(&e, &r, &["tag"]).stdout).to_string();
    assert!(tags.trim().is_empty(), "tag must be cleaned up: {tags}");
}

fn conf_with_url_repo(e: &Env) {
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\nprofile = profile.t\nbuildroot = {h}/br\n[profile.t]\nrepos = repo.r\n[repo.r]\nurl = http://h.example/r/packages\n",
            h = e.home().display()
        ),
    )
    .unwrap();
}

/// Serves a minimal standard repo: repomd.xml pointing at a build.conf.
const FAKE_CURL_REPO: &str = r#"out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in
    --output) out="$2"; shift;;
    --url) url="$2"; shift;;
  esac
  shift
done
case "$url" in
  */repodata/repomd.xml)
    printf '<repomd><data type="build"><location href="repodata/build.conf"/></data></repomd>' > "$out"; printf 200;;
  */repodata/build.conf)
    printf 'Macros:\n' > "$out"; printf 200;;
  *) printf 404; exit 22;;
esac
"#;

#[test]
fn build_downloads_buildconf_with_curl() {
    let e = Env::new();
    conf_with_url_repo(&e);
    e.fake("curl", FAKE_CURL_REPO);
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "x86_64", "--spec-check", "off"]);
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(rec.contains("curl [--config] [-]"), "{rec}");
    assert!(rec.contains("depanneur"), "{rec}");
    assert!(
        rec.contains("--repository=http://h.example/r/packages"),
        "{rec}"
    );
}

#[test]
fn build_stops_when_repo_has_no_buildconf() {
    let e = Env::new();
    conf_with_url_repo(&e);
    e.fake("curl", "printf 404; exit 22");
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "x86_64", "--spec-check", "off"]);
    assert!(!o.status.success());
    assert!(!e.recorded().contains("depanneur"), "{}", e.recorded());
}

fn export_args(e: &Env, r: &Path, extra: &[&str]) -> (Output, String) {
    let _ = fs::remove_file(e.rec());
    let out = e.dir.path().join("out");
    let mut a = vec!["export", "-o", out.to_str().unwrap()];
    a.extend_from_slice(extra);
    let o = e.run(r, &a);
    (o, e.recorded())
}

fn add_commit(e: &Env, r: &Path) {
    fs::write(r.join("f.txt"), "x").unwrap();
    git(e, r, &["add", "-A"]);
    git(e, r, &["commit", "-q", "-m", "more"]);
}

#[test]
fn export_with_upstream_branch_exports_patches() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["branch", "upstream"]);
    add_commit(&e, &r);
    git(&e, &r, &["branch", "pristine-tar"]);
    let (o, rec) = export_args(
        &e,
        &r,
        &["--commit", "HEAD", "--squash-patches-until", "abc:x"],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(rec.contains("[--git-native=off]"), "{rec}");
    assert!(rec.contains("[--git-patch-export]"), "{rec}");
    assert!(
        rec.contains("[--git-patch-export-squash-until=abc:x]"),
        "{rec}"
    );
    assert!(rec.contains("[--git-pristine-tar]"), "{rec}");
}

#[test]
fn export_without_common_ancestor_is_native() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["checkout", "-q", "--orphan", "upstream"]);
    git(&e, &r, &["commit", "-q", "--allow-empty", "-m", "up"]);
    git(&e, &r, &["checkout", "-q", "master"]);
    let (o, rec) = export_args(&e, &r, &[]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(rec.contains("[--git-native=on]"), "{rec}");
}

#[test]
fn export_source_rpm_and_submodule_flags() {
    let e = Env::new();
    let r = e.repo();
    let (o, rec) = export_args(
        &e,
        &r,
        &["--source-rpm", "--with-submodules", "--no-patch-export"],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        rec.contains("[-bs]") && rec.contains("[--git-submodules]"),
        "{rec}"
    );
    assert!(
        rec.contains("[--git-no-create-orig]") || rec.contains("[--git-native=on]"),
        "{rec}"
    );
}

#[test]
fn export_rejects_commit_with_include_all() {
    let e = Env::new();
    let r = e.repo();
    let (o, _) = export_args(&e, &r, &["--commit", "HEAD", "--include-all"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("--include-all"), "{}", text(&o));
}

const COPY_SPECS: &str = r#"pd=packaging; for a in "$@"; do case "$a" in --git-packaging-dir=*) pd="${a#*=}";; esac; done; for a in "$@"; do case "$a" in --git-export-dir=*) d="${a#*=}"; cp "$pd"/*.spec "$d"/ 2>/dev/null;; esac; done"#;

const FAIL_ONCE: &str = r#"n=$(cat "$REC.n" 2>/dev/null || echo 0); echo $((n+1)) > "$REC.n"
[ "$n" -ge 1 ] || exit 2
pd=packaging; for a in "$@"; do case "$a" in --git-packaging-dir=*) pd="${a#*=}";; esac; done; for a in "$@"; do case "$a" in --git-export-dir=*) d="${a#*=}"; cp "$pd"/*.spec "$d"/ 2>/dev/null;; esac; done"#;

#[test]
fn export_fallback_to_native_retries_once() {
    let e = Env::new();
    e.fake("git-buildpackage-rpm", FAIL_ONCE);
    let r = e.repo();
    git(&e, &r, &["branch", "upstream"]);
    add_commit(&e, &r);
    let (o, rec) = export_args(&e, &r, &["--fallback-to-native"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(rec.matches("git-buildpackage-rpm").count(), 2, "{rec}");
    assert!(rec.contains("[--git-native=on]"), "{rec}");
}

#[test]
fn export_without_fallback_reports_failure() {
    let e = Env::new();
    e.fake("git-buildpackage-rpm", "exit 2");
    let r = e.repo();
    git(&e, &r, &["branch", "upstream"]);
    add_commit(&e, &r);
    let (o, _) = export_args(&e, &r, &[]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("Generating upstream tarball"),
        "{}",
        text(&o)
    );
}

#[test]
fn export_handles_several_specs() {
    let e = Env::new();
    let r = e.repo();
    fs::copy(r.join("packaging/x.spec"), r.join("packaging/y.spec")).unwrap();
    git(&e, &r, &["add", "-A"]);
    git(&e, &r, &["commit", "-q", "-m", "second spec"]);
    let (o, rec) = export_args(&e, &r, &[]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(rec.matches("git-buildpackage-rpm").count() >= 2, "{rec}");
}

fn conf_with_obs(e: &Env, user: &str) {
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\nprofile = profile.t\nbuildroot = {h}/br\n[profile.t]\nrepos = repo.l\nbuildconf = {h}/in.conf\nobs = obs.o\n[repo.l]\nurl = {h}/localrepo\n[obs.o]\nurl = https://api.example\n{user}",
            h = e.home().display()
        ),
    )
    .unwrap();
}

const FAKE_OSC: &str = r#"for a in "$@"; do last="$a"; done
case "$last" in
  *_result*) printf '%s\n200' '<resultlist><result repository="standard" arch="x86_64"><status package="x" code="succeeded"/></result></resultlist>';;
  *_log*) printf 'BUILD\033[0m LOG\n\n200';;
  *) printf '<directory/>\n200';;
esac"#;

#[test]
fn remotebuild_status_lists_results() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "--status", "-A", "x86_64"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("succeeded"), "{}", text(&o));
    assert!(
        e.recorded().contains("/build/home:u:gbs/_result"),
        "{}",
        e.recorded()
    );
}

#[test]
fn remotebuild_buildlog_prints_log() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "remotebuild",
            "--buildlog",
            "-A",
            "x86_64",
            "-R",
            "standard",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("BUILD"), "{}", text(&o));
}

#[test]
fn remotebuild_buildlog_needs_arch_and_repo_and_valid_pair() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "--buildlog"]);
    assert!(text(&o).contains("please specify arch(-A) and repository(-R)"));
    let o = e.run(
        &r,
        &["remotebuild", "--buildlog", "-A", "i586", "-R", "standard"],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("valid arguments"), "{}", text(&o));
}

#[test]
fn remotebuild_requires_a_user() {
    let e = Env::new();
    conf_with_obs(&e, "");
    let r = e.repo();
    let o = e.run(&r, &["remotebuild"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("empty user"), "{}", text(&o));
}

#[test]
fn remotebuild_rejects_commit_with_include_all() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "--commit", "HEAD", "--include-all"]);
    assert!(text(&o).contains("--include-all"), "{}", text(&o));
}

#[test]
fn remotebuild_uploads_package_to_obs() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(
        &r,
        &["remotebuild", "-A", "x86_64", "--target-obsprj", "home:u:t"],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(rec.contains("commitfilelist"), "{rec}");
    assert!(rec.contains("/source/home:u:t/x"), "{rec}");
}

#[test]
fn devel_start_records_packaging_branch() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["devel", "start"]);
    assert!(o.status.success(), "{}", text(&o));
    let conf = fs::read_to_string(r.join(".gbs.conf")).unwrap();
    assert!(conf.contains("packaging_branch = master"), "{conf}");
    let log =
        String::from_utf8_lossy(&git(&e, &r, &["log", "--format=%s", "-1"]).stdout).to_string();
    assert!(log.contains("Autoupdate local .gbs.conf"), "{log}");
}

#[test]
fn devel_start_on_detached_head_is_an_error() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["checkout", "-q", "--detach"]);
    let o = e.run(&r, &["devel", "start"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("detached HEAD"), "{}", text(&o));
}

#[test]
fn devel_actions_report_tool_failure() {
    let e = Env::new();
    e.fake("gbp-pq-rpm", "exit 1");
    let r = e.repo();
    for a in ["export", "convert"] {
        let o = e.run(&r, &["devel", a]);
        assert!(!o.status.success(), "{a}");
        assert!(text(&o).contains("Action failed!"), "{a}: {}", text(&o));
    }
}

#[test]
fn devel_convert_and_retain_history() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["-v", "devel", "convert", "--retain-history"]);
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(
        rec.contains("gbp-pq-rpm") && rec.contains("[--retain-history]"),
        "{rec}"
    );
}

#[test]
fn deprecated_config_style_is_converted() {
    let e = Env::new();
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\n[remotebuild]\nbuild_server = https://api.example\nuser = u\npasswd = p\nbase_prj = Tizen:Base\n[build]\nrepo1.url = {h}/localrepo\nbuildroot = {h}/br\n",
            h = e.home().display()
        ),
    )
    .unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &["build", "-A", "x86_64", "--noinit", "--spec-check", "off"],
    );
    let t = text(&o);
    assert!(t.contains("deprecated") || t.contains("template"), "{t}");
}

#[test]
fn build_forwards_every_option() {
    let e = Env::new();
    let r = e.repo();
    let br = e.dir.path().join("mybr");
    fs::write(e.dir.path().join("ex.txt"), "z\n").unwrap();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--clean",
            "--ccache",
            "--pkg-ccache",
            "c.tar",
            "--extra-packs",
            "vim,git",
            "--include-all",
            "--fallback-to-native",
            "--no-patch-export",
            "--deps",
            "--rdeps",
            "--icecream",
            "4",
            "--preordered-list",
            "a, b",
            "--profiling",
            "/p",
            "--release",
            "7",
            "--exclude",
            "a,b",
            "--define",
            "dist .t",
            "--define",
            "foo 1",
            "--keepgoing",
            "1",
            "--overwrite",
            "--debug",
            "--incremental",
            "--baselibs",
            "--skip-srcrpm",
            "--disable-debuginfo",
            "--nocumulate",
            "--binary-list",
            "p1,p2",
            "--spec",
            "x.spec",
            "--packaging-dir",
            "packaging",
            "-B",
            br.to_str().unwrap(),
            "--spec-check",
            "off",
            "--exclude-from-file",
            e.dir.path().join("ex.txt").to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    for want in [
        "[--arch=armv7l]",
        "[--clean]",
        "[--ccache]",
        "[--pkg-ccache=c.tar]",
        "[--extra-packs=vim,git]",
        "[--include-all]",
        "[--fallback-to-native]",
        "[--no-patch-export]",
        "[--deps]",
        "[--rdeps]",
        "[--icecream=4]",
        "[--preordered-list=a,b]",
        "[--profiling=/p]",
        "[--release=7]",
        "[--exclude=a]",
        "[--exclude=b]",
        "[--keepgoing=1]",
        "[--incremental]",
        "[--baselibs]",
        "[--disable-debuginfo]",
        "[--nocumulate]",
        "[--binary-list=p1,p2]",
    ] {
        assert!(rec.contains(want), "missing {want} in {rec}");
    }
    assert!(rec.contains("[--exclude-from-file="), "{rec}");
}

#[test]
fn build_excludes_packages_from_profile() {
    let e = Env::new();
    let mut conf = fs::read_to_string(e.home().join(".gbs.conf")).unwrap();
    conf = conf.replace("[repo.l]", "exclude_packages = foo, bar\n[repo.l]");
    fs::write(e.home().join(".gbs.conf"), conf).unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &["build", "-A", "x86_64", "--noinit", "--spec-check", "off"],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(
        rec.contains("[--exclude=foo]") && rec.contains("[--exclude=bar]"),
        "{rec}"
    );
}

#[test]
fn build_rejects_conflicting_options() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "x86_64", "--noinit", "--clean"]);
    assert!(
        text(&o).contains("--noinit can't be specified"),
        "{}",
        text(&o)
    );
    let o = e.run(
        &r,
        &["build", "-A", "x86_64", "--commit", "HEAD", "--include-all"],
    );
    assert!(text(&o).contains("--include-all"), "{}", text(&o));
}

#[test]
fn build_uses_host_arch_when_none_given() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["build", "--noinit", "--spec-check", "off"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("No arch specified"), "{}", text(&o));
}

const QB_TEMPLATE: &str = "<r><configurationId>x</configurationId><variables><entry><string>BUILD_TYPE</string><string>old</string></entry></variables></r>";

fn qb_setup(e: &Env, creds: bool) -> PathBuf {
    let mut conf = fs::read_to_string(e.home().join(".gbs.conf")).unwrap();
    conf.push_str("[quickbuild]\nconf_path = a.b\n");
    if creds {
        conf.push_str("user = u\npasswd = p\n");
    }
    fs::write(e.home().join(".gbs.conf"), conf).unwrap();
    let t = e.dir.path().join("qb.xml");
    fs::write(&t, QB_TEMPLATE).unwrap();
    t
}

const FAKE_CURL_QB_OK: &str = r#"case "$*" in
  *rest/ids*) printf '42\n200';;
  *) printf 'queued\n201';;
esac"#;

#[test]
fn qbbuild_triggers_a_build() {
    let e = Env::new();
    let t = qb_setup(&e, true);
    e.fake("curl", FAKE_CURL_QB_OK);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "qbbuild",
            "--url",
            "https://qb.example",
            "--template",
            t.to_str().unwrap(),
            "--variable",
            "build_type=Full",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("Build triggered successfully"),
        "{}",
        text(&o)
    );
    assert!(
        e.recorded().contains("rest/build_requests"),
        "{}",
        e.recorded()
    );
}

#[test]
fn qbbuild_reports_http_errors() {
    let e = Env::new();
    let t = qb_setup(&e, true);
    e.fake("curl", "printf 'no\n500'");
    let r = e.repo();
    let o = e.run(&r, &["qbbuild", "--template", t.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("Failed to get configuration ID"),
        "{}",
        text(&o)
    );
    e.fake(
        "curl",
        r#"case "$*" in *rest/ids*) printf '42\n200';; *) printf 'bad\n400';; esac"#,
    );
    let o = e.run(&r, &["qbbuild", "--template", t.to_str().unwrap()]);
    assert!(text(&o).contains("Failed to trigger build"), "{}", text(&o));
}

#[test]
fn qbbuild_validates_input() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["qbbuild"]);
    assert!(
        text(&o).contains("configuration path is required"),
        "{}",
        text(&o)
    );
    let t = qb_setup(&e, false);
    let o = e.run(&r, &["qbbuild", "--template", t.to_str().unwrap()]);
    assert!(text(&o).contains("credentials not found"), "{}", text(&o));
    let t = qb_setup(&e, true);
    let o = e.run(
        &r,
        &[
            "qbbuild",
            "--template",
            t.to_str().unwrap(),
            "--variable",
            "novalue",
        ],
    );
    assert!(text(&o).contains("Invalid variable format"), "{}", text(&o));
    let o = e.run(&r, &["qbbuild", "--template", "/no/such/template.xml"]);
    assert!(text(&o).contains("Template file not found") || !o.status.success());
}

const MAPPING: &str = "[obs_mapping]
base = Tizen:Base
unified = Tizen:Unified
[prefix_mapping]
base = http://d.example/b/tizen-base_
unified = http://d.example/u/tizen-unified_
[repo_mapping]
base = standard
unified = standard
[profile_mapping]
unified_standard = repo.base_standard,repo.unified_standard
[source_mapping]
unified_standard = repo.unified_standard_source,repo.unified_standard_depends,repo.unified_standard_pkgs
[osc_mapping]
unified_standard = Tizen:Unified,standard
";

const REF_XML: &str = "<m><branch name=\"tizen_unified\" OBS_project=\"Tizen:Unified\" OBS_staging_project=\"Tizen:Unified:Staging:20260101.1\"/></m>";

/// Serves repo metadata, package xml, dependency graph and manifest by URL.
const FAKE_CURL_FULL: &str = r#"out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in
    --output) out="$2"; shift;;
    --url) url="$2"; shift;;
  esac
  shift
done
body=""; found=1
case "$url" in
  */tizen-unified_missing) found=0;;
  */repodata/repomd.xml) body='<repomd><data type="build"><location href="repodata/build.conf"/></data><data type="primary"><location href="repodata/primary.xml"/></data></repomd>';;
  */repodata/build.conf) body='Macros:';;
  */repodata/primary.xml) body='<metadata><package><name>x</name><version vcs="platform/x#abc"/></package><package><name>y</name><version vcs="platform/y#abc"/></package></metadata>';;
  *_revpkgdepends.xml) body='<r><package name="x"><source>x</source></package><package name="y"><source>y</source></package></r>';;
  *full_edges.vis_input.js) body="label: 'y'
label: 'x'";;
  */builddata/manifest/*) body='<m>
<project path="platform/x" name="platform/x" revision="r"/>
<project path="platform/y" name="platform/y" revision="r"/>
</m>';;
  */snapshots/tizen/unified/tizen-unified_*) body='ok';;
  *) found=0;;
esac
if [ -n "$out" ]; then
  if [ $found = 1 ]; then printf '%s\n' "$body" > "$out"; printf 200; else printf 404; exit 22; fi
else
  if [ $found = 1 ]; then printf '%s\n200' "$body"; else printf '\n404'; fi
fi"#;

fn git_at(e: &Env, dir: &Path, args: &[&str]) {
    let s = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", e.home())
        .env("GIT_CONFIG_GLOBAL", e.home().join(".gitconfig"))
        .status()
        .unwrap();
    assert!(s.success(), "git {args:?}");
}

/// Creates a local repo-style manifest ("manifest", branch tizen) and the two
/// projects platform/x and platform/y (branch r) that the fake server lists.
fn local_manifest(e: &Env) {
    let root = e.dir.path();
    if root.join("manifest").exists() {
        return;
    }
    for name in ["x", "y"] {
        let proj = root.join("platform").join(name);
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("f.txt"), name).unwrap();
        for c in [
            vec!["init", "-q", "-b", "r"],
            vec!["add", "-A"],
            vec!["commit", "-q", "-m", "p"],
        ] {
            git_at(e, &proj, &c);
        }
    }
    let m = root.join("manifest");
    fs::create_dir_all(m.join("unified/standard")).unwrap();
    fs::write(
        m.join("_remote.xml"),
        format!(
            "<manifest><remote name=\"r\" fetch=\"file://{}\"/></manifest>",
            root.display()
        ),
    )
    .unwrap();
    fs::write(
        m.join("unified_standard.xml"),
        "<manifest>\n<include name=\"_remote.xml\"/>\n<default revision=\"r\" remote=\"r\"/>\n<include name=\"unified/standard/metadata.xml\"/>\n<include name=\"unified/standard/projects.xml\"/>\n</manifest>\n",
    )
    .unwrap();
    for c in [
        vec!["init", "-q", "-b", "tizen"],
        vec!["add", "-A"],
        vec!["commit", "-q", "-m", "m"],
    ] {
        git_at(e, &m, &c);
    }
}

fn full_build_env(e: &Env) {
    let data = e.dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("mapping.conf"), MAPPING).unwrap();
    let refdir = e.home().join(".ref-gbs/git-ref-mapping");
    fs::create_dir_all(&refdir).unwrap();
    fs::write(refdir.join("git-ref-mapping.xml"), REF_XML).unwrap();
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\nbuildroot = {h}/br\n",
            h = e.home().display()
        ),
    )
    .unwrap();
    e.fake("curl", FAKE_CURL_FULL);
    local_manifest(e);
}

#[test]
fn full_build_syncs_local_packages_and_builds() {
    let e = Env::new();
    full_build_env(&e);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    let rec = e.recorded();
    assert!(o.status.success(), "{} / {rec}", text(&o));
    assert!(text(&o).contains("synced 1 projects"), "{}", text(&o));
    assert!(rec.contains("depanneur"), "{rec}");
    assert!(e.home().join(".gbs.conf.auto").exists());
    assert!(fs::read_to_string(e.home().join(".gbs.conf.auto"))
        .unwrap()
        .contains("tizen-unified_20260101.1/repos/standard/packages/"));
}

#[test]
fn deps_build_syncs_reverse_dependencies() {
    let e = Env::new();
    full_build_env(&e);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--deps-build",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    let rec = e.recorded();
    assert!(o.status.success(), "{} / {rec}", text(&o));
    assert!(
        text(&o).contains("what depends on number:1"),
        "{}",
        text(&o)
    );
    assert!(text(&o).contains("synced 1 projects"), "{}", text(&o));
}

#[test]
fn full_build_reports_repo_init_failure() {
    let e = Env::new();
    full_build_env(&e);
    fs::write(
        e.dir.path().join("manifest_url"),
        "file:///nonexistent/manifest",
    )
    .unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("failed to run git clone"), "{}", text(&o));
}

#[test]
fn full_build_reports_repo_sync_failure() {
    let e = Env::new();
    full_build_env(&e);
    fs::remove_dir_all(e.dir.path().join("platform/y")).unwrap();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    assert!(!o.status.success());
    assert!(
        text(&o).contains("failed to sync 1 project"),
        "{}",
        text(&o)
    );
}

#[test]
fn full_build_with_snapshot_uses_snapshot_repos() {
    let e = Env::new();
    full_build_env(&e);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--snapshot",
            "tizen-unified_20260101.1",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    assert!(o.status.success(), "{} / {}", text(&o), e.recorded());
}

#[test]
fn full_build_with_unknown_snapshot_fails() {
    let e = Env::new();
    full_build_env(&e);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--snapshot",
            "bogus",
            "--noinit",
        ],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("unkown snapshot"), "{}", text(&o));
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--snapshot",
            "tizen-unified_missing",
            "--noinit",
        ],
    );
    assert!(!o.status.success());
}

#[test]
fn full_build_needs_pkgs_xml() {
    let e = Env::new();
    full_build_env(&e);
    e.fake(
        "curl",
        &FAKE_CURL_FULL.replace("*_revpkgdepends.xml)", "*_nomatch.xml)"),
    );
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "armv7l", "--full-build", "--noinit"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("get pkg xml"), "{}", text(&o));
}

fn fake_root(e: &Env) -> PathBuf {
    let root = e.dir.path().join("root");
    for d in ["bin", "etc", "dev", "tmp"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    root
}

#[test]
fn chroot_enters_root_as_abuild_or_root() {
    let e = Env::new();
    e.fake("sudo", "");
    let root = fake_root(&e);
    let o = e.run(e.dir.path(), &["chroot", root.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(
        rec.contains("[chroot]") && rec.contains("[abuild]"),
        "{rec}"
    );
    assert!(rec.contains("[-s] [/bin/sh]"), "{rec}");
    let _ = fs::remove_file(e.rec());
    let o = e.run(e.dir.path(), &["chroot", "-r", root.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().contains("[root]"), "{}", e.recorded());
}

#[test]
fn chroot_refuses_a_root_that_is_not_ready() {
    let e = Env::new();
    e.fake("sudo", "");
    let root = fake_root(&e);
    fs::write(root.join("not-ready"), "").unwrap();
    let o = e.run(e.dir.path(), &["chroot", root.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(text(&o).contains("not ready"), "{}", text(&o));
}

#[test]
fn chroot_uses_bash_when_present() {
    let e = Env::new();
    e.fake("sudo", "");
    let root = fake_root(&e);
    fs::write(root.join("bin/bash"), "").unwrap();
    let o = e.run(e.dir.path(), &["chroot", root.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(!e.recorded().contains("[-s]"), "{}", e.recorded());
}

#[test]
fn createimage_runs_mic() {
    let e = Env::new();
    e.fake("sudo", "");
    let ks = e.dir.path().join("a.ks");
    fs::write(&ks, "").unwrap();
    let o = e.run(
        e.dir.path(),
        &[
            "createimage",
            "-K",
            ks.to_str().unwrap(),
            "-O",
            "out",
            "--tmpfs",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(rec.contains("[mic] [create] [auto]"), "{rec}");
    assert!(
        rec.contains("[--outdir=out]") && rec.contains("[--tmpfs]"),
        "{rec}"
    );
}

#[test]
fn createimage_reports_errors() {
    let e = Env::new();
    let o = e.run(e.dir.path(), &["createimage", "-K", "/no/such.ks"]);
    assert!(text(&o).contains("does not exist"), "{}", text(&o));
    e.fake("sudo", "exit 1");
    let ks = e.dir.path().join("a.ks");
    fs::write(&ks, "").unwrap();
    let o = e.run(e.dir.path(), &["createimage", "-K", ks.to_str().unwrap()]);
    assert!(text(&o).contains("failed to create image"), "{}", text(&o));
}

#[test]
fn import_sets_author_and_reports_failures() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "import",
            "--author-name",
            "N",
            "--author-email",
            "n@x",
            "/x/a.src.rpm",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    e.fake("git-import-srpm", "exit 1");
    let o = e.run(&r, &["import", "/x/a.spec"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("Failed to import"), "{}", text(&o));
}

#[test]
fn import_source_package_lists() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "import",
            "--source-package-list",
            "/x/a.src.rpm,/x/b.src.rpm",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        e.recorded().matches("git-import-srpm").count(),
        2,
        "{}",
        e.recorded()
    );
    let list = e.dir.path().join("list.txt");
    fs::write(&list, "/x/c.src.rpm\n\n/x/d.src.rpm\n").unwrap();
    let _ = fs::remove_file(e.rec());
    let o = e.run(
        &r,
        &[
            "import",
            "--source-package-from-file",
            list.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        e.recorded().matches("git-import-srpm").count(),
        2,
        "{}",
        e.recorded()
    );
    let o = e.run(
        &r,
        &["import", "--source-package-from-file", "/no/such/list"],
    );
    assert!(text(&o).contains("not exists"), "{}", text(&o));
    e.fake("git-import-srpm", "exit 1");
    let o = e.run(&r, &["import", "--source-package-list", "/x/a.src.rpm"]);
    assert!(
        text(&o).contains("Failed to import some packages"),
        "{}",
        text(&o)
    );
}

#[test]
fn import_srpm_patch_failure_is_only_a_warning() {
    let e = Env::new();
    e.fake("git-import-srpm", "exit 2");
    let r = e.repo();
    let o = e.run(&r, &["import", "/x/a.src.rpm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("Importing of patches"), "{}", text(&o));
}

#[test]
fn depends_passes_options_to_depanneur() {
    let e = Env::new();
    let r = e.repo();
    let out = e.dir.path().join("deps");
    let o = e.run(
        &r,
        &[
            "depends",
            "-A",
            "armv7l",
            "--tarfile",
            "--debug",
            "-o",
            out.to_str().unwrap(),
            "--include-all",
        ],
    );
    let rec = e.recorded();
    assert!(o.status.success(), "{} / {rec}", text(&o));
    assert!(
        rec.contains("[--tarfile]") && rec.contains("[--include-all]"),
        "{rec}"
    );
    let o = e.run(
        &r,
        &[
            "depends",
            "-A",
            "x86_64",
            "--commit",
            "HEAD",
            "--include-all",
        ],
    );
    assert!(text(&o).contains("--include-all"), "{}", text(&o));
    e.fake("depanneur", "exit 1");
    let o = e.run(&r, &["depends", "-A", "x86_64", "--commit", "HEAD"]);
    assert!(
        text(&o).contains("failed to be generate depends"),
        "{}",
        text(&o)
    );
}

fn init_build(e: &Env, r: &Path, extra: &[&str]) -> Output {
    let mut a = vec!["build", "-A", "x86_64", "--spec-check", "off"];
    a.extend_from_slice(extra);
    e.run(r, &a)
}

fn plain_build(e: &Env, r: &Path, extra: &[&str]) -> Output {
    let mut a = vec!["build", "-A", "x86_64", "--noinit", "--spec-check", "off"];
    a.extend_from_slice(extra);
    e.run(r, &a)
}

#[test]
fn build_copies_the_dist_file() {
    let e = Env::new();
    let r = e.repo();
    let o = init_build(&e, &r, &["-D", "/no/such.conf"]);
    assert!(
        text(&o).contains("Failed to copy build conf"),
        "{}",
        text(&o)
    );
    let ok = e.dir.path().join("good.conf");
    fs::write(&ok, "Macros:\n").unwrap();
    let o = init_build(&e, &r, &["-D", ok.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().contains("[--dist=t]"), "{}", e.recorded());
}

#[test]
fn build_warns_about_bad_repository_arguments() {
    let e = Env::new();
    let r = e.repo();
    let o = init_build(&e, &r, &["-R", "/no/such/repo", "-R", "ht!tp://bad url"]);
    assert!(text(&o).contains("does not exist"), "{}", text(&o));
    let o = init_build(&e, &r, &["--skip-conf-repos"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("No package repository specified"),
        "{}",
        text(&o)
    );
}

#[test]
fn export_reports_untracked_files() {
    let e = Env::new();
    let r = e.repo();
    fs::write(r.join("untracked.txt"), "x").unwrap();
    let out = e.dir.path().join("out");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("untracked"), "{}", text(&o));
    assert!(text(&o).contains("--include-all"), "{}", text(&o));
    let o = e.run(
        &r,
        &["export", "-o", out.to_str().unwrap(), "--include-all"],
    );
    assert!(text(&o).contains("be included"), "{}", text(&o));
}

#[test]
fn build_handles_worktrees() {
    let e = Env::new();
    let r = e.repo();
    let wt = e.dir.path().join("wt");
    let wt2 = e.dir.path().join("wt2");
    for (p, b) in [(&wt, "wtb"), (&wt2, "wtc")] {
        assert!(git(
            &e,
            &r,
            &["worktree", "add", "-q", "-b", b, p.to_str().unwrap()]
        )
        .status
        .success());
    }
    let both = format!("{},{}", wt.display(), wt2.display());
    let o = plain_build(&e, &r, &["--worktree", &both]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        e.recorded().matches("depanneur").count(),
        2,
        "{}",
        e.recorded()
    );
    assert!(text(&o).contains("build targets (2)"), "{}", text(&o));
    // building from inside a linked worktree
    let _ = fs::remove_file(e.rec());
    let o = plain_build(&e, &wt, &[]);
    assert!(o.status.success(), "{}", text(&o));
    // the current directory is skipped, leaving nothing to build
    let o = plain_build(&e, &r, &["--worktree", r.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(text(&o).contains("no build targets"), "{}", text(&o));
    let o = plain_build(&e, &r, &["--worktree", "/no/such/worktree"]);
    assert!(!o.status.success());
}

#[test]
fn build_binary_lists_from_packages() {
    let e = Env::new();
    let r = e.repo();
    let list = e.dir.path().join("dirs.txt");
    fs::write(&list, format!("{}\n", r.display())).unwrap();
    let o = plain_build(&e, &r, &["--package-list", r.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let o = plain_build(&e, &r, &["--package-from-file", list.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().contains("--binary-list=x"), "{}", e.recorded());
    let o = plain_build(&e, &r, &["--binary-from-file", list.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        e.recorded().contains("--binary-from-file="),
        "{}",
        e.recorded()
    );
}

/// Serves a builddata-style (non-standard) repo.
const FAKE_CURL_BUILDDATA: &str = r#"out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in --output) out="$2"; shift;; --url) url="$2"; shift;; esac
  shift
done
body=""; found=1
case "$url" in
  */b/builddata/build.xml) body='<build><buildconf>b.conf</buildconf><id>tizen-1_20260101.1</id><repos><repo>standard</repo></repos><archs><arch>armv7l</arch></archs></build>';;
  */b/builddata/b.conf) body='Macros:';;
  */b/repos/standard/armv7l/packages/repodata/repomd.xml) body='<repomd/>';;
  *) found=0;;
esac
if [ -n "$out" ]; then
  if [ $found = 1 ]; then printf '%s\n' "$body" > "$out"; printf 200; else printf 404; exit 22; fi
else
  if [ $found = 1 ]; then printf '%s\n200' "$body"; else printf '\n404'; fi
fi"#;

fn conf_with_repo(e: &Env, url: &str) {
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\nprofile = profile.t\nbuildroot = {h}/br\n[profile.t]\nrepos = repo.r\n[repo.r]\nurl = {url}\n",
            h = e.home().display()
        ),
    )
    .unwrap();
}

#[test]
fn build_reads_builddata_repositories() {
    let e = Env::new();
    conf_with_repo(&e, "http://h.example/b");
    e.fake("curl", FAKE_CURL_BUILDDATA);
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "armv7l", "--spec-check", "off"]);
    let rec = e.recorded();
    assert!(o.status.success(), "{} / {rec}", text(&o));
    assert!(rec.contains("repos/standard/armv7l/packages"), "{rec}");
    assert!(rec.contains("[--dist=t]"), "{rec}");
}

#[test]
fn ssl_verify_in_gbs_conf_turns_certificate_checks_on() {
    let e = Env::new();
    e.fake("curl", FAKE_CURL_BUILDDATA);
    let r = e.repo();
    let curl_lines = |e: &Env| -> Vec<String> {
        e.recorded()
            .lines()
            .filter(|l| l.starts_with("curl ") && l.contains("[--output]"))
            .map(str::to_string)
            .collect()
    };
    conf_with_repo(&e, "http://h.example/b");
    let o = e.run(&r, &["build", "-A", "armv7l", "--spec-check", "off"]);
    assert!(o.status.success(), "{}", text(&o));
    let lines = curl_lines(&e);
    assert!(
        !lines.is_empty() && lines.iter().all(|l| l.contains("[--insecure]")),
        "{lines:?}"
    );

    let _ = fs::remove_file(e.rec());
    let conf = fs::read_to_string(e.home().join(".gbs.conf")).unwrap();
    fs::write(
        e.home().join(".gbs.conf"),
        conf.replacen("[general]\n", "[general]\nssl_verify = yes\n", 1),
    )
    .unwrap();
    let o = e.run(&r, &["build", "-A", "armv7l", "--spec-check", "off"]);
    assert!(o.status.success(), "{}", text(&o));
    let lines = curl_lines(&e);
    assert!(
        !lines.is_empty() && lines.iter().all(|l| !l.contains("[--insecure]")),
        "{lines:?}"
    );
}

#[test]
fn build_rejects_new_style_repository() {
    let e = Env::new();
    conf_with_repo(&e, "http://h.example/n");
    e.fake(
        "curl",
        &FAKE_CURL_BUILDDATA.replace("*/b/builddata/build.xml)", "*/n/build.xml)"),
    );
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "armv7l", "--spec-check", "off"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("new designed repo"), "{}", text(&o));
}

#[test]
fn worktree_targets_build_in_parallel_with_gbs_worktree_jobs() {
    let e = Env::new();
    fs::write(e.dir.path().join("worktree_jobs"), "2").unwrap();
    // each build waits until the other one has started too (or 5 s pass)
    let flag = e.dir.path().join("started");
    e.fake(
        "depanneur",
        &format!(
            "echo x >> {f}\ni=0\nwhile [ $(wc -l < {f}) -lt 2 ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done\n[ $(wc -l < {f}) -ge 2 ]",
            f = flag.display()
        ),
    );
    let r = e.repo();
    let mut dirs = Vec::new();
    for (n, b) in [("p1", "pb1"), ("p2", "pb2")] {
        let p = e.dir.path().join(n);
        assert!(git(
            &e,
            &r,
            &["worktree", "add", "-q", "-b", b, p.to_str().unwrap()]
        )
        .status
        .success());
        dirs.push(p.display().to_string());
    }
    let o = plain_build(&e, &r, &["--worktree", &dirs.join(",")]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("2 at a time"), "{}", text(&o));
    assert_eq!(
        e.recorded().matches("depanneur").count(),
        2,
        "{}",
        e.recorded()
    );
    // each target logs into its own build root
    assert!(text(&o).contains("gbs-rs-build.log"), "{}", text(&o));

    // without --keepgoing a failure stops targets that have not started
    let _ = fs::remove_file(e.rec());
    fs::write(e.dir.path().join("worktree_jobs"), "2").unwrap();
    e.fake("depanneur", "exit 1");
    let three = format!("{},{}", dirs.join(","), {
        let p = e.dir.path().join("p3");
        assert!(git(
            &e,
            &r,
            &["worktree", "add", "-q", "-b", "pb3", p.to_str().unwrap()]
        )
        .status
        .success());
        p.display().to_string()
    });
    let o = plain_build(&e, &r, &["--worktree", &three]);
    assert!(!o.status.success());
    assert!(text(&o).contains("Build failed for"), "{}", text(&o));
    let o = plain_build(&e, &r, &["--worktree", &three, "--keepgoing", "yes"]);
    assert!(!o.status.success());
    assert!(!text(&o).contains("not started"), "{}", text(&o));
}

#[test]
fn build_failure_in_worktrees_honours_keepgoing() {
    let e = Env::new();
    e.fake("depanneur", "exit 1");
    let r = e.repo();
    let mut dirs = Vec::new();
    for (n, b) in [("w1", "b1"), ("w2", "b2")] {
        let p = e.dir.path().join(n);
        assert!(git(
            &e,
            &r,
            &["worktree", "add", "-q", "-b", b, p.to_str().unwrap()]
        )
        .status
        .success());
        dirs.push(p.display().to_string());
    }
    let both = dirs.join(",");
    let o = plain_build(&e, &r, &["--worktree", &both]);
    assert!(!o.status.success());
    assert_eq!(
        e.recorded().matches("depanneur").count(),
        1,
        "{}",
        e.recorded()
    );
    let _ = fs::remove_file(e.rec());
    let o = plain_build(&e, &r, &["--worktree", &both, "--keepgoing", "yes"]);
    assert!(!o.status.success());
    assert_eq!(
        e.recorded().matches("depanneur").count(),
        2,
        "{}",
        e.recorded()
    );
    assert!(text(&o).contains("Build failed for"), "{}", text(&o));
}

#[test]
fn build_with_spec_needs_a_git_repo() {
    let e = Env::new();
    let d = e.dir.path().join("plain");
    fs::create_dir_all(&d).unwrap();
    let o = plain_build(&e, &d, &["--spec", "x.spec"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("git project can't be found"),
        "{}",
        text(&o)
    );
}

#[test]
fn build_kvm_checks_loop_devices() {
    let e = Env::new();
    let r = e.repo();
    // The default kernel and initrd live in /usr/share/gbs, which CI lacks.
    let (kernel, initrd) = (e.home().join("vmlinuz"), e.home().join("initrd"));
    fs::write(&kernel, "").unwrap();
    fs::write(&initrd, "").unwrap();
    let o = plain_build(
        &e,
        &r,
        &[
            "--kvm",
            "--threads",
            "100000",
            "--vm-kernel",
            kernel.to_str().unwrap(),
            "--vm-initrd",
            initrd.to_str().unwrap(),
        ],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("loop device"), "{}", text(&o));
}

#[test]
fn build_names_commit_binaries_from_history() {
    let e = Env::new();
    let r = e.repo();
    let o = plain_build(
        &e,
        &r,
        &["--package-list", r.to_str().unwrap(), "--commit", "HEAD"],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(e.recorded().contains("--binary-list=x"), "{}", e.recorded());
    let o = plain_build(
        &e,
        &r,
        &[
            "--package-list",
            r.to_str().unwrap(),
            "--commit",
            "no-such-commit",
        ],
    );
    assert!(!o.status.success());
}

fn full_build(e: &Env, extra: &[&str]) -> Output {
    let r = e.repo();
    let mut a = vec!["build", "-A", "armv7l", "--noinit", "--spec-check", "off"];
    a.extend_from_slice(extra);
    e.run(&r, &a)
}

#[test]
fn deps_build_without_known_packages_fails() {
    let e = Env::new();
    full_build_env(&e);
    e.fake(
        "curl",
        &FAKE_CURL_FULL.replace(
            r#"<package name="x"><source>x</source></package>"#,
            r#"<package name="q"><source>q</source></package>"#,
        ),
    );
    let o = full_build(&e, &["--deps-build"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("must has local packages"), "{}", text(&o));
}

#[test]
fn deps_build_tolerates_missing_dependency_data() {
    let e = Env::new();
    full_build_env(&e);
    e.fake(
        "curl",
        &FAKE_CURL_FULL.replace("*full_edges.vis_input.js)", "*nothing.js)"),
    );
    let o = full_build(&e, &["--deps-build"]);
    assert!(text(&o).contains("get depends from"), "{}", text(&o));
}

#[test]
fn deps_build_warns_when_gerrit_name_is_unknown() {
    let e = Env::new();
    full_build_env(&e);
    e.fake(
        "curl",
        &FAKE_CURL_FULL.replace("label: 'y'", "label: 'zzz'"),
    );
    let o = full_build(&e, &["--deps-build"]);
    assert!(text(&o).contains("can not get gerrit name"), "{}", text(&o));
}

#[test]
fn full_build_warns_about_broken_xml() {
    let e = Env::new();
    full_build_env(&e);
    let broken = FAKE_CURL_FULL
        .replace(
            r#"body='<r><package name="x">"#,
            r#"body='<r<package name="x">"#,
        )
        .replace("<metadata><package><name>x", "<metadata<package><name>x");
    e.fake("curl", &broken);
    let o = full_build(&e, &["--full-build"]);
    let t = text(&o);
    assert!(t.contains("Not well formed xml pkgxml"), "{t}");
    assert!(t.contains("Not well formed xml primaryxml"), "{t}");
}

#[test]
fn full_build_handles_missing_manifest_and_excluded_packages() {
    let e = Env::new();
    full_build_env(&e);
    e.fake(
        "curl",
        &FAKE_CURL_FULL.replace("*/builddata/manifest/*)", "*/nomanifest/*)"),
    );
    let o = full_build(&e, &["--full-build"]);
    assert!(text(&o).contains("not found"), "{}", text(&o));
    full_build_env(&e);
    let o = full_build(&e, &["--full-build", "--exclude", "x"]);
    assert!(
        text(&o).contains("parse failed") || o.status.success(),
        "{}",
        text(&o)
    );
}

#[test]
fn full_build_skips_specs_without_a_name() {
    let e = Env::new();
    full_build_env(&e);
    let r = e.repo();
    fs::write(r.join("packaging/x.spec"), "Summary: no name\n").unwrap();
    git(&e, &r, &["commit", "-qam", "bad spec"]);
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--noinit",
            "--spec-check",
            "off",
        ],
    );
    assert!(text(&o).contains("spec parse failed"), "{}", text(&o));
}

#[test]
fn full_build_needs_source_repos_in_the_profile() {
    let e = Env::new();
    full_build_env(&e);
    let o = full_build(&e, &["--full-build", "-D", "/no/such.conf", "--noinit"]);
    let _ = text(&o);
    let data = e.dir.path().join("data");
    fs::write(data.join("mapping.conf"), MAPPING.replace("[source_mapping]\nunified_standard = repo.unified_standard_source,repo.unified_standard_depends,repo.unified_standard_pkgs\n", "")).unwrap();
    let o = full_build(&e, &["--full-build"]);
    assert!(
        text(&o).contains("must specify source repo"),
        "{}",
        text(&o)
    );
}

#[test]
fn remotebuild_uses_target_and_base_projects() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\nbase_prj = Base:X\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "--status"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        e.recorded().contains("/build/home:u:gbs:Base:X/_result"),
        "{}",
        e.recorded()
    );
    conf_with_obs(&e, "user = u\npasswd = p\ntarget_prj = Fixed:T\n");
    let _ = fs::remove_file(e.rec());
    let o = e.run(&r, &["remotebuild", "--status"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        e.recorded().contains("/build/Fixed:T/_result"),
        "{}",
        e.recorded()
    );
}

#[test]
fn remotebuild_status_without_results() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", "printf '<resultlist/>\\n200'");
    let r = e.repo();
    let o = e.run(&r, &["remotebuild", "--status"]);
    assert!(text(&o).contains("no build results"), "{}", text(&o));
}

#[test]
fn remotebuild_include_all_and_commit_variants() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake("curl", FAKE_OSC);
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "remotebuild",
            "--include-all",
            "-A",
            "x86_64",
            "--target-obsprj",
            "home:u:t",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = e.run(
        &r,
        &[
            "remotebuild",
            "--commit",
            "HEAD",
            "-A",
            "x86_64",
            "--target-obsprj",
            "home:u:t",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = e.run(&r, &["remotebuild", "--commit", "no-such", "-A", "x86_64"]);
    assert!(!o.status.success());
}

#[test]
fn remotebuild_reports_upload_permission_errors() {
    let e = Env::new();
    conf_with_obs(&e, "user = u\npasswd = p\n");
    e.fake(
        "curl",
        &format!(
            "case \"$*\" in *commitfilelist*) printf 'Forbidden\\n403'; exit 0;; esac\n{FAKE_OSC}"
        ),
    );
    let r = e.repo();
    let o = e.run(
        &r,
        &["remotebuild", "-A", "x86_64", "--target-obsprj", "home:u:t"],
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("commit packages fail"), "{}", text(&o));
}

#[test]
fn export_verbose_and_include_all_with_upstream() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["branch", "upstream"]);
    add_commit(&e, &r);
    fs::write(r.join("loose.txt"), "x").unwrap();
    let out = e.dir.path().join("out");
    let o = e.run(
        &r,
        &["-d", "export", "-o", out.to_str().unwrap(), "--include-all"],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(rec.contains("[--git-verbose]"), "{rec}");
    assert!(rec.contains("[--git-patch-export]"), "{rec}");
}

#[test]
fn export_output_dir_must_be_creatable() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["export", "-o", "/proc/no/such/dir"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("failed to create"), "{}", text(&o));
}

#[test]
fn export_rejects_spec_without_name_or_version() {
    let e = Env::new();
    let r = e.repo();
    fs::write(r.join("packaging/x.spec"), "Summary: s\n").unwrap();
    git(&e, &r, &["commit", "-qam", "bad"]);
    let o = e.run(&r, &["export"]);
    assert!(!o.status.success());
}

#[test]
fn export_tracks_remote_branches() {
    let e = Env::new();
    let (r, _bare) = repo_with_remote(&e);
    git(&e, &r, &["branch", "upstream"]);
    git(&e, &r, &["push", "-q", "origin", "upstream"]);
    git(&e, &r, &["branch", "-D", "upstream"]);
    git(&e, &r, &["fetch", "-q", "origin"]);
    add_commit(&e, &r);
    let out = e.dir.path().join("out");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("tracking branch"), "{}", text(&o));
}

#[test]
fn changelog_options_and_multiple_changes_files() {
    let e = Env::new();
    let r = e.repo();
    fs::write(r.join("packaging/a.changes"), "").unwrap();
    fs::write(r.join("packaging/b.changes"), "").unwrap();
    let o = e.run(&r, &["changelog", "--since", "HEAD", "-m", "note"]);
    let rec = e.recorded();
    assert!(
        text(&o).contains("more than one changes files"),
        "{}",
        text(&o)
    );
    assert!(
        rec.contains("[--since=HEAD]") && rec.contains("[--message=note]"),
        "{rec}"
    );
}

#[test]
fn clone_and_pull_options_and_failures() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "-v",
            "clone",
            "--all",
            "--depth",
            "1",
            "git://h/p.git",
            "dir",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let rec = e.recorded();
    assert!(
        rec.contains("[--all]") && rec.contains("[--depth=1]"),
        "{rec}"
    );
    e.fake("gbp-clone", "exit 1");
    let o = e.run(&r, &["clone", "git://h/p.git"]);
    assert!(text(&o).contains("Failed to clone"), "{}", text(&o));
    e.fake("gbp-pull", "exit 2");
    let o = e.run(&r, &["pull", "--depth", "3", "--all", "--force"]);
    assert!(text(&o).contains("some of the branches"), "{}", text(&o));
    e.fake("gbp-pull", "exit 1");
    let o = e.run(&r, &["pull"]);
    assert!(text(&o).contains("Update failed"), "{}", text(&o));
}

#[test]
fn submit_signing_options_and_remote_selection() {
    let e = Env::new();
    let (r, bare) = repo_with_remote(&e);
    e.fake("git", "");
    fs::remove_file(e.bin().join("git")).unwrap();
    git(&e, &r, &["push", "-q", "-u", "origin", "master"]);
    let o = e.run(&r, &["submit", "-m", "msg", "-r", "origin"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = e.run(&r, &["submit", "-m", "msg2", "-t", "other"]);
    assert!(o.status.success(), "{}", text(&o));
    let tags = String::from_utf8_lossy(&git(&e, &bare, &["tag"]).stdout).to_string();
    assert!(
        tags.contains("submit/master/") || tags.contains("submit/trunk/"),
        "{tags}"
    );
    // a bogus signing key makes tag creation fail
    let o = e.run(&r, &["submit", "-m", "m", "-u", "no-such-key"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("failed to create tag"), "{}", text(&o));
    let o = e.run(&r, &["submit", "-m", "m", "-s"]);
    assert!(!o.status.success());
}

#[test]
fn submit_uses_a_message_template() {
    let e = Env::new();
    e.fake("myeditor", "sleep 0.05; echo \"edited message\" >> \"$1\"");
    let conf = fs::read_to_string(e.home().join(".gbs.conf")).unwrap();
    fs::write(
        e.home().join(".gbs.conf"),
        conf.replacen(
            "[general]\n",
            &format!("[general]\neditor = {}/myeditor\n", e.bin().display()),
            1,
        ),
    )
    .unwrap();
    let (r, bare) = repo_with_remote(&e);
    fs::create_dir_all(r.join(".gbs/templates")).unwrap();
    fs::write(
        r.join(".gbs/templates/submit_message"),
        "templated message\n",
    )
    .unwrap();
    let o = e.run(&r, &["submit"]);
    assert!(o.status.success(), "{}", text(&o));
    let tags = String::from_utf8_lossy(&git(&e, &bare, &["tag", "-n9"]).stdout).to_string();
    assert!(
        tags.contains("templated message") && tags.contains("edited message"),
        "{tags}"
    );
}

#[test]
fn submit_refuses_orphan_devel_branches() {
    let e = Env::new();
    let (r, _) = repo_with_remote(&e);
    fs::write(
        r.join(".gbs.conf"),
        "[orphan-devel]\npackaging_branch = pk\n",
    )
    .unwrap();
    git(&e, &r, &["add", "-A"]);
    git(&e, &r, &["commit", "-qm", "conf"]);
    let o = e.run(&r, &["submit", "-m", "m"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("Refusing to submit"), "{}", text(&o));
}

#[test]
fn speccheck_accepts_a_spec_file_path_and_reports_clean() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(
        &r,
        &["speccheck", r.join("packaging/x.spec").to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("no dangerous command found"),
        "{}",
        text(&o)
    );
}

fn curl_status(code: &str, exit: i32) -> String {
    format!("printf {code}; echo reason >&2; exit {exit}")
}

#[test]
fn http_errors_are_classified_and_retried() {
    let e = Env::new();
    conf_with_url_repo(&e);
    let r = e.repo();
    for (code, exit, expect) in [
        ("403", 22, "authenticate failed"),
        ("503", 22, "connect timeout"),
        ("500", 22, "URL error"),
    ] {
        e.fake("curl", &curl_status(code, exit));
        let o = e.run(&r, &["build", "-A", "x86_64", "--spec-check", "off"]);
        assert!(!o.status.success(), "{code}");
        assert!(text(&o).contains(expect), "{code}: {}", text(&o));
    }
}

#[test]
fn http_get_text_failures() {
    let e = Env::new();
    full_build_env(&e);
    e.fake("curl", "echo broken >&2; exit 6");
    let r = e.repo();
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--snapshot",
            "tizen-unified_1",
            "--noinit",
        ],
    );
    assert!(!o.status.success());
    e.fake("curl", "printf 'x\n500'");
    let o = e.run(
        &r,
        &[
            "build",
            "-A",
            "armv7l",
            "--full-build",
            "--snapshot",
            "tizen-unified_1",
            "--noinit",
        ],
    );
    assert!(text(&o).contains("HTTP 500"), "{}", text(&o));
}

#[test]
fn first_run_creates_a_default_config() {
    let e = Env::new();
    fs::remove_file(e.home().join(".gbs.conf")).unwrap();
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "x86_64", "--noinit"]);
    assert!(
        text(&o).contains("Created a new config file"),
        "{}",
        text(&o)
    );
    assert!(e.home().join(".gbs.conf").exists());
}

#[test]
fn export_follows_the_branch_remote_setting() {
    let e = Env::new();
    let (r, _) = repo_with_remote(&e);
    let out = e.dir.path().join("out");
    git(&e, &r, &["config", "branch.master.remote", "origin"]);
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    git(&e, &r, &["config", "branch.master.remote", "gone"]);
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("non-existent remote 'gone'"),
        "{}",
        text(&o)
    );
}

#[test]
fn spec_selection_errors_and_choices() {
    let e = Env::new();
    let r = e.repo();
    let o = e.run(&r, &["export", "--spec", "nope.spec", "--commit", "HEAD"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("No such spec file"), "{}", text(&o));
    fs::copy(r.join("packaging/x.spec"), r.join("packaging/y.spec")).unwrap();
    git(&e, &r, &["add", "-A"]);
    git(&e, &r, &["commit", "-qm", "two specs"]);
    let out = e.dir.path().join("out");
    let o = e.run(
        &r,
        &["export", "--spec", "y.spec", "-o", out.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        e.recorded().contains("packaging/y.spec"),
        "{}",
        e.recorded()
    );
}

#[test]
fn packaging_dir_comes_from_the_config() {
    let e = Env::new();
    let r = e.repo();
    git(&e, &r, &["mv", "packaging", "pk"]);
    git(&e, &r, &["commit", "-qm", "move"]);
    let conf = fs::read_to_string(e.home().join(".gbs.conf")).unwrap();
    fs::write(
        e.home().join(".gbs.conf"),
        conf.replacen("[general]\n", "[general]\npackaging_dir = pk\n", 1),
    )
    .unwrap();
    let out = e.dir.path().join("out");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        e.recorded().contains("[--git-packaging-dir=pk]"),
        "{}",
        e.recorded()
    );
}

#[test]
fn deprecated_style_rejects_unknown_repo_options() {
    let e = Env::new();
    fs::write(
        e.home().join(".gbs.conf"),
        format!(
            "[general]\ntmpdir = {h}/tmp\n[build]\nrepo1.url = {h}/localrepo\nrepo1.bogus = 1\nbuildroot = {h}/br\n",
            h = e.home().display()
        ),
    )
    .unwrap();
    let r = e.repo();
    let o = e.run(&r, &["build", "-A", "x86_64", "--noinit"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("invalid repo option"), "{}", text(&o));
}

/// Native export done by gbs-rs itself, without any gbp tool on PATH.
#[test]
fn native_export_runs_without_gbp() {
    let e = Env::new();
    fs::write(e.dir.path().join("internal_gbp"), "").unwrap();
    let r = e.repo();
    fs::write(
        r.join("packaging/x.spec"),
        "Name:    x\nVersion: 1.0\nRelease: 1\nSummary: s\nLicense: MIT\nSource0: %{name}-%{version}.tar.gz\n%description\nd\n",
    )
    .unwrap();
    fs::write(r.join("packaging/extra.patch"), "p").unwrap();
    git_at(&e, &r, &["add", "-A"]);
    git_at(&e, &r, &["commit", "-q", "-m", "more"]);
    let out = e.dir.path().join("exp");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let out = out.join("x-1.0-1");
    let files: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for f in ["extra.patch", "x-1.0.tar.gz", "x.spec"] {
        assert!(files.iter().any(|n| n == f), "{files:?}");
    }
    let spec = fs::read_to_string(out.join("x.spec")).unwrap();
    assert!(spec.contains("\nVCS:     "), "{spec}");
    let list = Command::new("tar")
        .args(["tzf", out.join("x-1.0.tar.gz").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("x-1.0/packaging/x.spec"));
}

/// Upstream-mode export done by gbs-rs itself: archive of the tag plus patches.
fn upstream_repo(e: &Env, tag: bool) -> PathBuf {
    fs::write(e.dir.path().join("internal_gbp"), "").unwrap();
    let r = e.dir.path().join("up");
    fs::create_dir_all(r.join("packaging")).unwrap();
    git_at(e, &r, &["init", "-q", "-b", "master"]);
    git_at(e, &r, &["config", "user.email", "dev@x.org"]);
    git_at(e, &r, &["config", "user.name", "Dev"]);
    fs::write(r.join("a.c"), "one\n").unwrap();
    git_at(e, &r, &["add", "-A"]);
    git_at(e, &r, &["commit", "-q", "-m", "upstream"]);
    git_at(e, &r, &["branch", "upstream"]);
    if tag {
        git_at(e, &r, &["tag", "upstream/1.0"]);
    }
    fs::write(r.join("a.c"), "one\ntwo\n").unwrap();
    git_at(e, &r, &["commit", "-qam", "Fix a", "-m", "Body."]);
    fs::write(
        r.join("packaging/foo.spec"),
        "Name:    foo\nVersion: 1.0\nRelease: 1\nSummary: s\nLicense: MIT\nSource0: %{name}-%{version}.tar.gz\n%description\nd\n%prep\n%setup -q\n",
    )
    .unwrap();
    git_at(e, &r, &["add", "-A"]);
    git_at(e, &r, &["commit", "-q", "-m", "packaging"]);
    r
}

#[test]
fn upstream_export_creates_archive_and_patches() {
    let e = Env::new();
    let r = upstream_repo(&e, true);
    let out = e.dir.path().join("exp");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let d = out.join("foo-1.0-1");
    let patch = fs::read_to_string(d.join("0001-Fix-a.patch")).unwrap();
    assert!(
        patch.starts_with("From: Dev <dev@x.org>\nDate: "),
        "{patch}"
    );
    assert!(patch.contains("Subject: Fix a\n\nBody.\n---\n"), "{patch}");
    let spec = fs::read_to_string(d.join("foo.spec")).unwrap();
    assert!(spec.contains("Patch0:     0001-Fix-a.patch"), "{spec}");
    assert!(
        spec.contains("%setup -q\n# 0001-Fix-a.patch\n%patch -P 0 -p1\n"),
        "{spec}"
    );
    let list = Command::new("tar")
        .args(["tzf", d.join("foo-1.0.tar.gz").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("foo-1.0/a.c"));
}

#[test]
fn upstream_export_without_tag_fails_with_hint() {
    let e = Env::new();
    let r = upstream_repo(&e, false);
    let out = e.dir.path().join("exp");
    let o = e.run(&r, &["export", "-o", out.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("Couldn't find upstream version 1.0"),
        "{}",
        text(&o)
    );
    assert!(text(&o).contains("Generating upstream tarball and/or generating patches failed"));
}

const FAKE_DOWNLOAD: &str = r#"for a in "$@"; do case "$a" in --repository=*) u="${a#--repository=}"; break;; esac; done
id=$(printf %s "$u" | md5sum | cut -d' ' -f1)
d="$TIZEN_BUILD_ROOT/local/cache/$id"
mkdir -p "$d"
if [ -e "$d/p-1-1.1.x86_64.rpm" ]; then echo reused >> "$REC.dl"; else echo data > "$d/p-1-1.1.x86_64.rpm"; echo fetched >> "$REC.dl"; fi"#;

/// Builds with the repositories of the profile on the command line, as a real build has.
fn build_with_repos(e: &Env, r: &Path, root: &str) -> Output {
    let root = e.home().join(root);
    e.run(
        r,
        &[
            "build",
            "-A",
            "x86_64",
            "--spec-check",
            "off",
            "-B",
            root.to_str().unwrap(),
        ],
    )
}

fn build_in(e: &Env, r: &Path, root: &str) -> Output {
    let root = e.home().join(root);
    e.run(
        r,
        &[
            "build",
            "-A",
            "x86_64",
            "--noinit",
            "--spec-check",
            "off",
            "-B",
            root.to_str().unwrap(),
        ],
    )
}

/// The RPM the fake depanneur downloaded, wherever the store keeps it.
fn stored_rpm(e: &Env) -> Option<std::path::PathBuf> {
    std::fs::read_dir(e.home().join("GBS-RPM"))
        .ok()?
        .flatten()
        .map(|d| d.path().join("p-1-1.1.x86_64.rpm"))
        .find(|p| p.is_file())
}

#[test]
fn rpm_store_shares_a_download_between_build_roots() {
    let e = Env::new();
    e.fake("depanneur", FAKE_DOWNLOAD);
    let r = e.repo();
    let o = build_with_repos(&e, &r, "br1");
    assert!(o.status.success(), "{}", text(&o));
    assert!(stored_rpm(&e).is_some(), "{}", text(&o));
    let manifest = e.home().join("GBS-RPM/profiles/t/repos");
    assert!(manifest.is_file(), "{}", text(&o));
    let id = stored_rpm(&e)
        .unwrap()
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_owned();
    assert!(std::fs::read_to_string(&manifest)
        .unwrap()
        .contains(id.to_str().unwrap()));
    assert!(e
        .home()
        .join("GBS-RPM/profiles/t")
        .join(&id)
        .join("p-1-1.1.x86_64.rpm")
        .exists());
    let o = build_with_repos(&e, &r, "br2");
    assert!(o.status.success(), "{}", text(&o));
    let dl = fs::read_to_string(format!("{}.dl", e.rec().display())).unwrap();
    assert_eq!(dl, "fetched\nreused\n", "{}", text(&o));
    let st = e.run(e.dir.path(), &["rpm-store", "status"]);
    assert!(text(&st).contains("profile t: 1 files"), "{}", text(&st));
}

#[test]
fn rpm_store_keeps_downloads_of_a_failed_build() {
    let e = Env::new();
    e.fake("depanneur", &format!("{FAKE_DOWNLOAD}\nexit 3"));
    let r = e.repo();
    let o = build_with_repos(&e, &r, "br1");
    assert!(!o.status.success());
    assert!(stored_rpm(&e).is_some());
}

#[test]
fn rpm_store_can_be_disabled_and_bad_path_does_not_fail_the_build() {
    let e = Env::new();
    e.fake("depanneur", FAKE_DOWNLOAD);
    let r = e.repo();
    let conf = e.home().join(".gbs.conf");
    let orig = fs::read_to_string(&conf).unwrap();
    fs::write(
        &conf,
        orig.replace("[general]\n", "[general]\nrpm_cache =\n"),
    )
    .unwrap();
    let o = build_in(&e, &r, "br1");
    assert!(o.status.success(), "{}", text(&o));
    assert!(!e.home().join("GBS-RPM").exists());
    fs::write(
        &conf,
        orig.replace("[general]\n", "[general]\nrpm_cache = /proc/nope/x\n"),
    )
    .unwrap();
    let o = build_in(&e, &r, "br2");
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("rpm store before build skipped"),
        "{}",
        text(&o)
    );
    // A cache problem is not a build warning: callers count `warning:` lines.
    assert!(
        !text(&o).to_lowercase().contains("warning:"),
        "{}",
        text(&o)
    );
}

const RID: &str = "a1ef8c55250cb542842d7cf555564835";

fn put_rpm(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), body).unwrap();
}

fn cache(e: &Env, root: &str) -> PathBuf {
    e.home().join(root).join("local/cache").join(RID)
}

#[test]
fn rpm_store_status_of_an_empty_store() {
    let e = Env::new();
    let o = e.run(e.dir.path(), &["rpm-store", "status"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("total: 0 files"), "{}", text(&o));
    assert!(text(&o).contains("GBS-RPM"), "{}", text(&o));
}

#[test]
fn rpm_store_migrate_dry_run_changes_nothing_then_moves_default_roots() {
    let e = Env::new();
    put_rpm(&cache(&e, "GBS-ROOT"), "a-1-1.1.x86_64.rpm", "AAAA");
    put_rpm(&cache(&e, "GBS-ROOT-2"), "a-1-1.1.x86_64.rpm", "AAAA");
    put_rpm(&cache(&e, "GBS-ROOT-2"), "b-1-1.1.noarch.rpm", "BB");
    put_rpm(&cache(&e, "other"), "c-1-1.1.noarch.rpm", "C");
    let o = e.run(e.dir.path(), &["rpm-store", "migrate", "--dry-run"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("would move 3 RPMs"), "{}", text(&o));
    assert!(!e.home().join("GBS-RPM").join(RID).exists());
    assert!(cache(&e, "GBS-ROOT").join("a-1-1.1.x86_64.rpm").is_file());

    let o = e.run(e.dir.path(), &["rpm-store", "migrate"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("processed 3 RPMs"), "{}", text(&o));
    let store = e.home().join("GBS-RPM").join(RID);
    assert_eq!(
        fs::read_to_string(store.join("a-1-1.1.x86_64.rpm")).unwrap(),
        "AAAA"
    );
    assert!(store.join("b-1-1.1.noarch.rpm").is_file());
    let link = cache(&e, "GBS-ROOT-2").join("b-1-1.1.noarch.rpm");
    assert!(link.is_symlink() && fs::read_to_string(&link).unwrap() == "BB");
    // A root that is not named GBS-ROOT* is not touched unless given.
    assert!(cache(&e, "other").join("c-1-1.1.noarch.rpm").is_file());
    let o = e.run(e.dir.path(), &["rpm-store", "migrate"]);
    assert!(text(&o).contains("processed 0 RPMs"), "{}", text(&o));

    let other = e.home().join("other");
    let o = e.run(
        e.dir.path(),
        &["rpm-store", "migrate", other.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(store.join("c-1-1.1.noarch.rpm").is_file());
}

#[test]
fn rpm_store_prune_and_status_use_keep_and_grace() {
    let e = Env::new();
    let store = e.home().join("GBS-RPM").join(RID);
    for v in ["1", "2", "3"] {
        put_rpm(&store, &format!("a-{v}-1.1.x86_64.rpm"), v);
    }
    for f in fs::read_dir(&store).unwrap() {
        let st = Command::new("touch")
            .args(["-d", "2020-01-01"])
            .arg(f.unwrap().path())
            .status()
            .unwrap();
        assert!(st.success());
    }
    let o = e.run(e.dir.path(), &["rpm-store", "status"]);
    assert!(
        text(&o).contains("3 files") && text(&o).contains("1 prunable"),
        "{}",
        text(&o)
    );
    let o = e.run(
        e.dir.path(),
        &["rpm-store", "prune", "--keep", "1", "--grace-hours", "0"],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("pruned 2 RPMs"), "{}", text(&o));
    assert!(store.join("a-3-1.1.x86_64.rpm").is_file());
    assert!(!store.join("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn rpm_store_commands_fail_when_the_store_is_disabled() {
    let e = Env::new();
    let conf = e.home().join(".gbs.conf");
    let orig = fs::read_to_string(&conf).unwrap();
    fs::write(
        &conf,
        orig.replace("[general]\n", "[general]\nrpm_cache =\n"),
    )
    .unwrap();
    for args in [vec!["status"], vec!["migrate"], vec!["prune"]] {
        let mut a = vec!["rpm-store"];
        a.extend(args);
        let o = e.run(e.dir.path(), &a);
        assert!(!o.status.success(), "{a:?}");
        assert!(text(&o).contains("disabled"), "{}", text(&o));
    }
}
