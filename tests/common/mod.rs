//! Helpers shared by the depanneur parity tests.
#![allow(dead_code)]
use gbs_rs::depanneur::repomd::{createrepomddeps, Fetcher};
use gbs_rs::depanneur::results::Sudo;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct NoNet;
impl Fetcher for NoNet {
    fn download(&self, _: &Path, url: &str) -> Result<(), String> {
        Err(format!("no network: {url}"))
    }
}

/// What the parity tests need from a gbs.conf profile.
pub struct Parity {
    /// The build root.
    pub base: PathBuf,
    /// The dist conf; its file stem is the dist name.
    pub conf: PathBuf,
    /// The profile's repositories as cached in the build root.
    pub repos: Vec<PathBuf>,
}

/// The build root, dist conf and cached repositories of a gbs.conf profile for `arch`.
///
/// Reads `~/.gbs.conf` (or `GBS_PARITY_CONF`) and its default profile (or
/// `GBS_PARITY_PROFILE`). The build root follows gbs (`TIZEN_BUILD_ROOT`,
/// then the profile, then `[general] buildroot`); `GBS_PARITY_ROOT` overrides
/// it. Each repository of the profile must have been fetched into
/// `<root>/local/cache/<md5 of its URL>` by an earlier build; the dist conf is
/// the one that build left in the scratch root, else the profile's `buildconf`.
pub fn setup_for(arch: &str) -> Option<Parity> {
    use gbs_rs::conf::Config;
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    let conf_file =
        std::env::var_os("GBS_PARITY_CONF").map_or_else(|| home.join(".gbs.conf"), PathBuf::from);
    let conf = Config::from_files(vec![conf_file]).ok()?;
    let profile = conf
        .profile(std::env::var("GBS_PARITY_PROFILE").ok().as_deref())
        .ok()?;
    let root_arg = std::env::var("GBS_PARITY_ROOT").ok();
    let base = PathBuf::from(
        gbs_rs::cmd::build::base_buildroot(&conf, root_arg.as_deref(), &profile).ok()?,
    );
    let mut repos = Vec::new();
    for r in &profile.repos {
        let dir = base
            .join("local/cache")
            .join(gbs_rs::rpm_store::repo_id(r.url.as_str()));
        if !dir.join("repodata/repomd.xml").exists() {
            eprintln!(
                "parity: {} has no cached repodata in {}",
                r.name,
                dir.display()
            );
            return None;
        }
        repos.push(dir);
    }
    // gbs copies the build conf into the scratch root under the dist name, which
    // depanneur needs; the profile's own buildconf file name is not a dist name
    let scratch = base.join(format!("local/BUILD-ROOTS/scratch.{arch}.0"));
    let mut confs: Vec<PathBuf> = std::fs::read_dir(scratch)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "conf"))
        .collect();
    confs.sort();
    let dist_conf = match confs.into_iter().next() {
        Some(c) => c,
        None => PathBuf::from(gbs_rs::util::expanduser(profile.buildconf.as_deref()?))
            .canonicalize()
            .ok()?,
    };
    (!repos.is_empty()).then_some(Parity {
        base,
        conf: dist_conf,
        repos,
    })
}

/// `setup_for("x86_64")` as (arch, dist conf, repositories).
pub fn setup() -> Option<(String, PathBuf, Vec<PathBuf>)> {
    let p = setup_for("x86_64")?;
    Some(("x86_64".to_string(), p.conf, p.repos))
}

/// Binary package names of the repositories that have dependencies of their own
/// and whose build dependencies can be expanded together (cached snapshots of
/// different repositories do not always fit, and a name that cannot be
/// installed makes every package that uses it fail to build).
pub fn binary_names(conf: &Path, repos: &[PathBuf]) -> Vec<String> {
    use gbs_rs::depanneur::arch_policy;
    use gbs_rs::depanneur::buildconf::read_config_dist;
    use gbs_rs::depanneur::depsolve::Solver;
    use gbs_rs::depanneur::repocache::{refresh_repo, RefreshOptions};
    let all = all_binary_names(repos);
    let archs = arch_policy("x86_64").expect("policy");
    let dist = conf
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let cfg = read_config_dist(
        Some(&dist),
        Some(&archs.join(":")),
        Some(&conf.parent().expect("dir").display().to_string()),
        "x86_64",
    )
    .expect("config");
    let mut cache = String::new();
    for r in repos {
        cache.push_str(
            &createrepomddeps(r.to_str().expect("utf8"), Path::new("/nonexistent"), &NoNet)
                .expect("repo"),
        );
        cache.push_str("D:\n");
    }
    let mut repo = refresh_repo(
        &cache,
        &RefreshOptions {
            archs: &archs,
            exportfilter: &cfg.exportfilter,
            dofileprovides: !cfg.fileprovides.is_empty(),
            use_higher_deps: false,
        },
    )
    .expect("repo");
    repo.index(&cfg.fileprovides);
    let mut solver = Solver::new(&cfg, repo);
    all.into_iter()
        .filter(|n| solver.get_build(&[], std::slice::from_ref(n)).is_ok())
        .collect()
}

fn all_binary_names(repos: &[PathBuf]) -> Vec<String> {
    let mut names = Vec::new();
    for r in repos {
        let t = createrepomddeps(r.to_str().expect("utf8"), Path::new("/nonexistent"), &NoNet)
            .expect("repo");
        for l in t.lines().filter(|l| l.starts_with("R:")) {
            if let Some(rest) = l.strip_prefix("R:") {
                let id = rest.split(": ").next().unwrap_or("");
                if let Some((n, _)) = id.rsplit_once('.') {
                    if !n.contains("devel") && !n.contains("debug") {
                        names.push(n.to_string());
                    }
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

pub struct Lcg(pub u64);
impl Lcg {
    pub fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

pub fn git(dir: &Path, args: &[&str]) {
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

/// Creates \`n\` packages; package i provides \`subs[i]\` and builds with some earlier ones.
pub fn make_tree(root: &Path, names: &[String], n: usize, seed: u64, cycle: bool) {
    let mut rng = Lcg(seed);
    let subs: Vec<String> = (0..n)
        .map(|_| names[rng.next(names.len())].clone())
        .collect();
    for i in 0..n {
        let dir = root.join(format!("src{i}"));
        std::fs::create_dir_all(dir.join("packaging")).expect("mkdir");
        let mut spec = format!("Name: pkg{i}\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nSource0: pkg{i}-1.tar.gz\n%package -n {}\nSummary: s\n", subs[i]);
        let mut wanted = Vec::new();
        for sj in subs.iter().take(i) {
            if rng.next(3) == 0 {
                wanted.push(sj.clone());
            }
        }
        if cycle && i == 0 && n > 1 {
            wanted.push(subs[n - 1].clone());
        }
        // a repository name some package of the tree provides would add a
        // dependency edge (possibly a cycle) the generator does not intend
        let extra = names[rng.next(names.len())].clone();
        if cycle || !subs.contains(&extra) {
            wanted.push(extra);
        }
        for w in wanted {
            spec.push_str(&format!("BuildRequires: {w}\n"));
        }
        // BuildRequires must be in the main preamble to count.
        let (head, tail) = spec.split_once("%package").expect("pkg");
        let breqs: String = tail
            .lines()
            .filter(|l| l.starts_with("BuildRequires"))
            .map(|l| format!("{l}\n"))
            .collect();
        let rest: String = tail
            .lines()
            .filter(|l| !l.starts_with("BuildRequires"))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(
            dir.join("packaging").join(format!("pkg{i}.spec")),
            format!(
                "{head}{breqs}%package{rest}%description\nd\n%description -n {}\nd\n",
                subs[i]
            ),
        )
        .expect("write");
        git(&dir, &["init", "-q"]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "init"]);
    }
}

pub const FAKE_SUDO: &str = r#"#!/bin/bash
printf 'SUDO' >> "$SUDO_LOG"; for a in "$@"; do printf ' [%s]' "$a" >> "$SUDO_LOG"; done; echo >> "$SUDO_LOG"
case "$1" in
/usr/bin/build)
  shift; root=""; spec=""
  while [ $# -gt 0 ]; do
    case "$1" in --root) root=$2; shift;; *.spec) spec=$1;; esac
    shift
  done
  name=$(basename "$spec" .spec)
  mkdir -p "$root/home/abuild/rpmbuild/RPMS/x86_64" "$root/home/abuild/rpmbuild/SRPMS"
  echo "log of $name" > "$root/.build.log"
  [ "$name" = "$FAIL_PKG" ] && exit 1
  cp "$RPM_SAMPLE" "$root/home/abuild/rpmbuild/RPMS/x86_64/$name-1-1.x86_64.rpm"
  cp "$SRPM_SAMPLE" "$root/home/abuild/rpmbuild/SRPMS/$name-1-1.src.rpm"
  exit 0;;
chroot)
  case "$*" in *_srcrpmdir*) echo /home/abuild/rpmbuild/SRPMS;; *) echo /home/abuild/rpmbuild/RPMS;; esac
  exit 0;;
/bin/mount|/bin/umount) exit 0;;
esac
exec "$@"
"#;

pub struct Fake {
    pub script: PathBuf,
    pub envs: Vec<(String, String)>,
}

impl Fake {
    fn cmd(&self, args: &[String]) -> Command {
        let mut c = Command::new(&self.script);
        c.args(args);
        for (k, v) in &self.envs {
            c.env(k, v);
        }
        c
    }
}

impl Sudo for Fake {
    fn run(&self, args: &[String]) -> i32 {
        self.cmd(args)
            .status()
            .map_or(-1, |s| s.code().unwrap_or(-1))
    }
    fn output(&self, args: &[String]) -> String {
        String::from_utf8_lossy(&self.cmd(args).output().expect("run").stdout).into_owned()
    }
}

pub fn sample(dir_glob_args: &[&str]) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "find {home}/GBS-ROOT*/local/repos {} 2>/dev/null | head -1",
            dir_glob_args.join(" ")
        ))
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!p.is_empty()).then(|| PathBuf::from(p))
}
