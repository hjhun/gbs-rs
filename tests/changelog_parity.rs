//! Parity of the in-process `gbs changelog` with the real `git-rpm-ch`.
//!
//! The native run gets a PATH without `git-rpm-ch`, so it cannot silently fall
//! back to gbp. Skipped when git-rpm-ch is not installed.
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

fn which(name: &str) -> Option<PathBuf> {
    std::env::var("PATH")
        .ok()?
        .split(':')
        .map(|d| Path::new(d).join(name))
        .find(|p| p.exists())
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Option<World> {
        which("git-rpm-ch")?;
        let w = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let home = w.dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\n name = Test User\n email = test@example.com\n[commit]\n gpgsign = false\n[init]\n defaultBranch = master\n",
        )
        .unwrap();
        fs::write(home.join(".gbs.conf"), "[general]\n").unwrap();
        let bin = w.dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        for t in ["git", "date", "sh", "true", "env", "sed", "cat"] {
            symlink(which(t)?, bin.join(t)).unwrap();
        }
        Some(w)
    }

    fn git(&self, repo: &Path, args: &[&str]) {
        let s = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("HOME", self.dir.path().join("home"))
            .env("GIT_CONFIG_GLOBAL", self.dir.path().join("home/.gitconfig"))
            .env("GIT_AUTHOR_DATE", "2020-01-02T03:04:05")
            .env("GIT_COMMITTER_DATE", "2020-01-02T03:04:05")
            .status()
            .unwrap();
        assert!(s.success(), "git {args:?}");
    }

    fn commit(&self, repo: &Path, file: &str, msg: &str) {
        let n = fs::read_to_string(repo.join(file)).unwrap_or_default();
        fs::write(repo.join(file), format!("{n}x\n")).unwrap();
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", msg]);
    }

    /// A repository with a spec and a history that exercises the formatter.
    fn repo(&self, name: &str, changes: Option<&str>) -> PathBuf {
        let r = self.dir.path().join(name);
        fs::create_dir_all(r.join("packaging")).unwrap();
        fs::write(
            r.join("packaging/x.spec"),
            "Name: x\nVersion: 1.0\nRelease: 1\nSummary: s\nLicense: MIT\n%description\nd\n",
        )
        .unwrap();
        self.git(&r, &["init", "-q"]);
        self.commit(&r, "a", "first commit");
        if let Some(c) = changes {
            fs::write(r.join("packaging/x.changes"), c).unwrap();
            self.git(&r, &["add", "-A"]);
            self.git(&r, &["commit", "-q", "-m", "add changes"]);
            self.git(&r, &["tag", "rel1"]);
        }
        self.commit(
            &r,
            "a",
            "fix crash on start\n\nFixes: #12, bgo#3\nCloses: 77\nSigned-off-by: A <a@b>",
        );
        self.commit(
            &r,
            "a",
            &format!(
                "{} long subject for wrapping\n\nCloses: 1234 5678",
                "w".repeat(52)
            ),
        );
        self.commit(&r, "a", "internal cleanup\n\ngbp-rpm-ch: ignore");
        self.commit(
            &r,
            "a",
            "add feature\n\nbody one\n\nbody two\ngbp-rpm-ch: full\nfixes: A-1\ngbp-rpm-ch: bogus",
        );
        self.commit(
            &r,
            "a",
            "short one\n\nbody\ngbp-rpm-ch: full\ngbp-rpm-ch: short",
        );
        self.git(&r, &["checkout", "-q", "-b", "side"]);
        self.commit(&r, "b", "side work");
        self.git(&r, &["checkout", "-q", "master"]);
        self.commit(&r, "a", "main work");
        self.git(&r, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        self.commit(&r, "a", "unicode \u{d55c}\u{ae00} subject");
        r
    }

    fn gbs(&self, repo: &Path, native: bool, args: &[&str]) -> (bool, String) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gbs-rs"));
        c.args(["-v", "-d"])
            .args(args)
            .current_dir(repo)
            .env_clear()
            .env("HOME", self.dir.path().join("home"))
            .env("GIT_CONFIG_GLOBAL", self.dir.path().join("home/.gitconfig"))
            .env("EDITOR", "true")
            .env("TZ", "UTC");
        if native {
            c.env("PATH", self.dir.path().join("bin"))
                .env("GBS_GBP", "internal");
        } else {
            let gbp_dir = which("git-rpm-ch").unwrap().parent().unwrap().to_path_buf();
            c.env(
                "PATH",
                format!(
                    "{}:{}",
                    self.dir.path().join("bin").display(),
                    gbp_dir.display()
                ),
            )
            .env("GBS_GBP", "external");
        }
        let o = c.output().unwrap();
        (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    }
}

const OLD: &str = "* Mon Jan 06 2020 Old Dev <old@example.com> rel1\n- earlier entry\n[Someone Else]\n- by someone\n  continued\n\n- last one\n\n* Fri Dec 06 2019 Older <o@example.com> 0.9\n- ancient\n\n";

fn compare(args: &[&str], changes: Option<&str>, expect: &str) {
    let Some(w) = World::new() else {
        eprintln!("git-rpm-ch not installed; skipping");
        return;
    };
    let a = w.repo("a", changes);
    let b = w.repo("b", changes);
    let (ok_a, err_a) = w.gbs(
        &a,
        false,
        &["changelog"]
            .iter()
            .chain(args)
            .copied()
            .collect::<Vec<_>>(),
    );
    let (ok_b, err_b) = w.gbs(
        &b,
        true,
        &["changelog"]
            .iter()
            .chain(args)
            .copied()
            .collect::<Vec<_>>(),
    );
    assert!(ok_a, "gbp failed: {err_a}");
    assert!(ok_b, "native failed: {err_b}");
    let ca = fs::read_to_string(a.join("packaging/x.changes")).unwrap();
    let cb = fs::read_to_string(b.join("packaging/x.changes")).unwrap();
    assert_eq!(ca, cb, "gbp:\n{ca}\nnative:\n{cb}");
    // the header carries the git describe of the (differently hashed) repos,
    // so also check that a real entry set was produced
    assert!(ca.contains(expect), "{ca}");
}

#[test]
fn new_changelog_with_all_commits() {
    compare(
        &["--all"],
        None,
        "- fix crash on start (Fixes: #12, bgo#3) (Closes: 77)",
    );
}

#[test]
fn continues_from_header_tag_and_keeps_old_sections() {
    compare(&[], Some(OLD), "- fix crash on start");
}

#[test]
fn since_option() {
    compare(
        &["--since", "HEAD~3"],
        Some(OLD),
        "- unicode \u{d55c}\u{ae00} subject",
    );
}

#[test]
fn message_option() {
    let Some(w) = World::new() else { return };
    let a = w.repo("a", Some(OLD));
    let b = w.repo("b", Some(OLD));
    let m = "first note\n\n  second note  ";
    let (ok_a, e_a) = w.gbs(&a, false, &["changelog", "-m", m]);
    let (ok_b, e_b) = w.gbs(&b, true, &["changelog", "-m", m]);
    assert!(ok_a && ok_b, "{e_a}\n{e_b}");
    let ca = fs::read_to_string(a.join("packaging/x.changes")).unwrap();
    let cb = fs::read_to_string(b.join("packaging/x.changes")).unwrap();
    assert_eq!(ca, cb);
    assert!(ca.contains("- second note\n"), "{ca}");
}

#[test]
fn unusual_input_falls_back_without_touching_the_file() {
    let Some(w) = World::new() else { return };
    let r = w.repo("a", Some("not a changelog\n"));
    let before = fs::read_to_string(r.join("packaging/x.changes")).unwrap();
    // native only: without git-rpm-ch on PATH the fallback fails, and the file is untouched
    let (ok, _) = w.gbs(&r, true, &["changelog", "--all"]);
    assert!(!ok);
    assert_eq!(
        fs::read_to_string(r.join("packaging/x.changes")).unwrap(),
        before
    );
}
