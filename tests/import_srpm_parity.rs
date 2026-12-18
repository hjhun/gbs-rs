//! Parity of the in-process `gbs import` of source rpms with the real `git-import-srpm`.
//!
//! The repositories are compared by tree, branch, tag and commit metadata
//! (commit ids differ because of timestamps). Skipped without rpmbuild or
//! git-import-srpm.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn have(tool: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {tool}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn sh(dir: &Path, script: &str) -> String {
    let o = Command::new("sh")
        .args(["-c", script])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{script}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Option<World> {
        for t in [
            "rpmbuild",
            "git-import-srpm",
            "rpm2cpio",
            "cpio",
            "rpmspec",
            "git",
        ] {
            if !have(t) {
                eprintln!("{t} not installed; skipping");
                return None;
            }
        }
        let w = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let home = w.home();
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\n name = Test User\n email = test@example.com\n[commit]\n gpgsign = false\n[init]\n defaultBranch = master\n",
        )
        .unwrap();
        fs::write(home.join(".gbs.conf"), "[general]\n").unwrap();
        Some(w)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// Builds a source rpm; `tarball` adds an upstream archive.
    fn srpm(&self, name: &str, version: &str, tarball: bool, packager: Option<&str>) -> PathBuf {
        self.srpm_with_patches(name, version, tarball, packager, &[])
    }

    /// Like [`World::srpm`] with `Patch<N>:` / `%patch<N> -p1` for each (file, content).
    fn srpm_with_patches(
        &self,
        name: &str,
        version: &str,
        tarball: bool,
        packager: Option<&str>,
        patches: &[(&str, &str)],
    ) -> PathBuf {
        let top = self.dir.path().join(format!("rpm-{name}-{version}"));
        for d in ["SOURCES", "SPECS", "SRPMS", "BUILD", "RPMS"] {
            fs::create_dir_all(top.join(d)).unwrap();
        }
        if tarball {
            let src = top.join(format!("src/{name}-{version}"));
            fs::create_dir_all(src.join("sub")).unwrap();
            fs::write(src.join("README"), format!("readme {version}\n")).unwrap();
            fs::write(src.join("sub/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
            sh(&src, "chmod +x sub/run.sh");
            fs::write(src.join(".hidden"), "h\n").unwrap();
            sh(
                &top.join("src"),
                &format!("tar czf ../SOURCES/{name}-{version}.tar.gz {name}-{version}"),
            );
        }
        fs::write(
            top.join(format!("SOURCES/{name}.manifest")),
            "<manifest/>\n",
        )
        .unwrap();
        let mut spec =
            format!("Name: {name}\nVersion: {version}\nRelease: 3\nSummary: s\nLicense: MIT\n");
        if let Some(p) = packager {
            spec.push_str(&format!("Packager: {p}\n"));
        }
        if tarball {
            spec.push_str(&format!("Source0: {name}-{version}.tar.gz\n"));
        }
        spec.push_str(&format!("Source1: {name}.manifest\n"));
        for (i, (file, content)) in patches.iter().enumerate() {
            spec.push_str(&format!("Patch{i}: {file}\n"));
            fs::write(top.join("SOURCES").join(file), content).unwrap();
        }
        spec.push_str("%description\nd\n%prep\n");
        if tarball {
            spec.push_str("%setup -q\n");
        }
        for (i, (file, _)) in patches.iter().enumerate() {
            spec.push_str(&format!("# {file}\n%patch{i} -p1\n"));
        }
        spec.push_str("%build\n%install\n%files\n");
        fs::write(top.join(format!("SPECS/{name}.spec")), spec).unwrap();
        sh(
            &top,
            &format!(
                "rpmbuild -bs --define '_topdir {}' --define '_srcrpmdir {}/SRPMS' SPECS/{name}.spec >/dev/null",
                top.display(),
                top.display()
            ),
        );
        top.join(format!("SRPMS/{name}-{version}-3.src.rpm"))
    }

    fn gbs(&self, cwd: &Path, native: bool, srpm: &Path) -> (bool, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_gbs-rs"))
            .args(["-v", "-d", "import"])
            .arg(srpm)
            .current_dir(cwd)
            .env("HOME", self.home())
            .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
            .env("GBS_GBP", if native { "internal" } else { "external" })
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .output()
            .unwrap();
        (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    }

    /// Everything that must be identical between the two imports.
    fn describe(&self, repo: &Path) -> String {
        let script = "git for-each-ref --format='%(refname) %(objecttype) %(*objecttype) tree=%(tree)%(*tree) %(contents:subject)' | sed 's/ [0-9a-f]\\{40\\} / /' | sort; \
             git log --all --topo-order --format='%an|%ae|%cn|%s|%P' | sed 's/[0-9a-f]\\{40\\}/H/g'; \
             for b in $(git for-each-ref --format='%(refname:short)' refs/heads); do echo == $b; git ls-tree -r $b; done; \
             git status --porcelain; git symbolic-ref HEAD";
        let envs = format!("export HOME={}; ", self.home().display());
        // pristine-tar's xdelta output differs between two runs of the same tool,
        // so only the names of its files are compared
        let out = sh(repo, &format!("{envs}{script}"));
        out.lines()
            .map(|l| {
                if l.starts_with("refs/heads/pristine-tar") {
                    l.split(" tree=").next().unwrap_or(l).to_string()
                } else if l.ends_with(".delta") {
                    l.split('\t').next_back().unwrap_or(l).to_string()
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn compare(w: &World, steps: &[(&Path, bool)]) {
    let a = w.dir.path().join("gbp");
    let b = w.dir.path().join("native");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    for (srpm, expect_new_repo) in steps {
        for (root, native) in [(&a, false), (&b, true)] {
            let (ok, out) = w.gbs(root, native, srpm);
            assert!(ok, "native={native}: {out}");
            if native {
                assert!(
                    !out.contains("git-import-srpm fallback"),
                    "fell back: {out}"
                );
            }
        }
        let _ = expect_new_repo;
    }
}

fn repos(w: &World, name: &str) -> (String, String) {
    (
        w.describe(&w.dir.path().join("gbp").join(name)),
        w.describe(&w.dir.path().join("native").join(name)),
    )
}

#[test]
fn new_repository_with_upstream_archive() {
    let Some(w) = World::new() else { return };
    let s = w.srpm("demo", "1.2", true, Some("Dev Eloper <dev@example.com>"));
    compare(&w, &[(&s, true)]);
    let (g, n) = repos(&w, "demo");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
    assert!(
        g.contains("upstream/1.2") && g.contains("vendor/1.2-3"),
        "{g}"
    );
}

#[test]
fn package_without_upstream_archive() {
    let Some(w) = World::new() else { return };
    let s = w.srpm("plain", "0.1", false, None);
    compare(&w, &[(&s, true)]);
    let (g, n) = repos(&w, "plain");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
}

#[test]
fn second_version_and_repeated_import_in_an_existing_repository() {
    let Some(w) = World::new() else { return };
    let s1 = w.srpm("demo", "1.2", true, Some("Dev Eloper <dev@example.com>"));
    let s2 = w.srpm("demo", "1.3", true, Some("Dev Eloper <dev@example.com>"));
    let a = w.dir.path().join("gbp");
    let b = w.dir.path().join("native");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    for (root, native) in [(&a, false), (&b, true)] {
        assert!(w.gbs(root, native, &s1).0);
        let repo = root.join("demo");
        // later imports run inside the repository
        for s in [&s2, &s2] {
            let (ok, out) = w.gbs(&repo, native, s);
            assert!(ok, "native={native}: {out}");
            if native {
                assert!(!out.contains("git-import-srpm fallback"), "{out}");
            }
        }
    }
    let (g, n) = repos(&w, "demo");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
    assert!(g.contains("upstream/1.3"), "{g}");
}

#[test]
fn dirty_repository_is_refused_and_left_alone() {
    let Some(w) = World::new() else { return };
    let s = w.srpm("demo", "1.2", true, None);
    let repo = w.dir.path().join("native/demo");
    fs::create_dir_all(&repo).unwrap();
    sh(&repo, "git init -q && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init && echo x > dirty");
    let (ok, _) = w.gbs(&repo, true, &s);
    assert!(!ok);
    assert_eq!(sh(&repo, "git tag; git branch --list").trim(), "* master");
}

const PLAIN: &str = "--- a/README\n+++ b/README\n@@ -1 +1,2 @@\n readme 1.2\n+plain line\n";
const MAIL: &str = "From 1111111111111111111111111111111111111111 Mon Sep 17 00:00:00 2001\nFrom: Pat Ch <pat@example.com>\nDate: Tue, 3 Mar 2020 10:11:12 +0900\nSubject: [PATCH] add a second line\n\nLonger explanation\nof the change.\n---\n README | 1 +\n 1 file changed, 1 insertion(+)\n\ndiff --git a/README b/README\n--- a/README\n+++ b/README\n@@ -1,2 +1,3 @@\n readme 1.2\n plain line\n+mail line\n";
const BROKEN: &str = "--- a/README\n+++ b/README\n@@ -1 +1 @@\n-does not match\n+x\n";

#[test]
fn patches_are_imported_and_removed_from_the_spec() {
    let Some(w) = World::new() else { return };
    let s = w.srpm_with_patches(
        "demo",
        "1.2",
        true,
        Some("Dev Eloper <dev@example.com>"),
        &[("0001-plain.patch", PLAIN), ("0002-mail.patch", MAIL)],
    );
    compare(&w, &[(&s, true)]);
    let (g, n) = repos(&w, "demo");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
    assert!(g.contains("Autoremove imported patches"), "{g}");
    assert!(g.contains("Pat Ch|pat@example.com"), "{g}");
}

#[test]
fn patch_without_packager_and_header() {
    let Some(w) = World::new() else { return };
    let s = w.srpm_with_patches("demo", "1.2", true, None, &[("fix.patch", PLAIN)]);
    compare(&w, &[(&s, true)]);
    let (g, n) = repos(&w, "demo");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
}

#[test]
fn a_patch_that_does_not_apply_leaves_the_same_state_as_gbp() {
    let Some(w) = World::new() else { return };
    let s = w.srpm_with_patches("demo", "1.2", true, None, &[("bad.patch", BROKEN)]);
    compare(&w, &[(&s, true)]);
    let (g, n) = repos(&w, "demo");
    assert_eq!(g, n, "gbp:\n{g}\nnative:\n{n}");
    assert!(!g.contains("vendor/1.2-3"), "{g}");
}
