use super::*;

fn load(text: &str) -> (tempfile::TempDir, Config) {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("gbs.conf");
    std::fs::write(&f, text).unwrap();
    let c = Config::from_files(vec![f]).unwrap();
    (d, c)
}

const PROFILE: &str = "[general]
profile = profile.t
[profile.t]
user = alice
obs = obs.o
repos = repo.a, bogus, repo.b
buildroot = /br
buildconf = ${tmpdir}/x.conf
exclude_packages = one, two,
source = repo.a
[obs.o]
url = https://api.example
base_prj = Base
target_prj = Target
[repo.a]
url = https://a.example/r
[repo.b]
url = /local/repo
user = bob
";

#[test]
fn resolves_profile() {
    let (_d, c) = load(PROFILE);
    let p = c.profile(None).unwrap();
    assert_eq!(p.repos.len(), 2);
    assert_eq!(p.repos[0].url.user.as_deref(), Some("alice"));
    assert_eq!(p.repos[1].url.user.as_deref(), Some("bob"));
    assert_eq!(p.obs.unwrap().base.as_deref(), Some("Base"));
    assert_eq!(p.buildconf.as_deref(), Some("/var/tmp/x.conf"));
    assert_eq!(p.exclude_packages, ["one", "two"]);
    assert!(p.source.is_some() && p.depends.is_none());
}

#[test]
fn profile_selection_errors() {
    let (_d, c) = load(PROFILE);
    assert!(c.profile(Some("missing")).is_err());
    assert!(c.profile(Some("profile.t")).is_ok());
    let (_d, c) = load("[general]\nprofile = wrong\n");
    assert!(c.profile(None).is_err());
    let (_d, c) = load("[general]\nprofile = profile.x\n[profile.x]\nobs = nope\n");
    assert!(c.profile(None).is_err());
    let (_d, c) = load("[general]\nprofile = profile.x\n[profile.x]\nrepos = repo.r\n[repo.r]\nurl = ${unknown}/a\n");
    assert!(c.profile(None).is_err());
}

#[test]
fn plaintext_password_is_rewritten() {
    let (d, c) =
        load("[general]\n# keep me\nuser = u\npasswd = hunter2\n[s]\npasswd = ${passwd}\n");
    let text = std::fs::read_to_string(d.path().join("gbs.conf")).unwrap();
    assert!(text.contains("# keep me"));
    assert!(text.contains("passwdx = "));
    assert!(!text.contains("hunter2"));
    assert_eq!(c.get("general", "passwd").unwrap(), "hunter2");
}

#[test]
fn bad_passwdx() {
    assert!(decode_passwd("!!!").is_err());
    assert!(decode_passwd("aGVsbG8=").is_err());
}

#[test]
fn layers_and_defaults() {
    let (d, mut c) = load("[general]\npackaging_dir = pk/\n");
    assert_eq!(c.packaging_dir(&None).unwrap(), "pk");
    assert_eq!(c.packaging_dir(&Some("cli/".into())).unwrap(), "cli");
    assert_eq!(c.get("general", "upstream_branch").unwrap(), "upstream");
    assert_eq!(c.orphan_packaging(), "");
    assert_eq!(c.tmpdir(), "/var/tmp");
    std::fs::write(
        d.path().join(".gbs.conf"),
        "[orphan-devel]\npackaging_branch = pkg\n",
    )
    .unwrap();
    c.read_local(d.path()).unwrap();
    assert_eq!(c.orphan_packaging(), "pkg");
    assert!(c.add(Path::new("/definitely/missing")).is_err());
}

#[test]
fn work_dir_dot_becomes_conf_dir() {
    let (d, c) = load("[general]\nwork_dir = .\n");
    assert_eq!(c.get("general", "work_dir").unwrap(), s(d.path()));
}

#[test]
fn truth_values() {
    assert!(is_true("Yes") && is_true("1") && !is_true("") && !is_true("no"));
}
