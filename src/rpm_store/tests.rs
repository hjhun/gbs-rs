use super::*;
use std::os::unix::fs::PermissionsExt;

const URL: &str = "http://repo.example/base/packages/";
static ID: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| repo_id(URL));

fn scope(profile: &str, urls: &[&str]) -> Scope {
    Scope::new(
        profile,
        &urls.iter().map(|u| (*u).to_string()).collect::<Vec<_>>(),
    )
}

struct Fx {
    _t: tempfile::TempDir,
    store: Store,
    scope: Scope,
    store_dir: PathBuf,
    root: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let store_dir = t.path().join("GBS-RPM");
    let root = t.path().join("GBS-ROOT");
    fs::create_dir_all(root.join("local/cache").join(&*ID)).unwrap();
    Fx {
        store: Store::new(&store_dir),
        scope: scope("profile.p1", &[URL]),
        store_dir,
        root,
        _t: t,
    }
}

impl Fx {
    fn cache(&self) -> PathBuf {
        self.root.join("local/cache").join(&*ID)
    }
    fn download(&self, name: &str, body: &str) {
        fs::write(self.cache().join(name), body).unwrap();
    }
    fn stored(&self, name: &str) -> PathBuf {
        self.store_dir.join(&*ID).join(name)
    }
    fn put(&self, name: &str, body: &str, age: Duration) {
        fs::create_dir_all(self.store_dir.join(&*ID)).unwrap();
        let p = self.stored(name);
        fs::write(&p, body).unwrap();
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }
    fn old(&self, name: &str, body: &str) {
        self.put(name, body, Duration::from_secs(10 * 24 * 3600));
    }
}

fn vc(a: &str, b: &str) -> Ordering {
    rpmvercmp(a, b)
}

#[test]
fn vercmp_follows_rpm() {
    assert_eq!(vc("1.0", "1.0"), Ordering::Equal);
    assert_eq!(vc("1.10", "1.9"), Ordering::Greater);
    assert_eq!(vc("1.0010", "1.10"), Ordering::Equal);
    assert_eq!(vc("1.0a", "1.0"), Ordering::Greater);
    assert_eq!(vc("2.1", "2.1.1"), Ordering::Less);
    assert_eq!(vc("1.0~rc1", "1.0"), Ordering::Less);
    assert_eq!(vc("1.0^git1", "1.0"), Ordering::Greater);
    assert_eq!(vc("1.0^git1", "1.0.1"), Ordering::Less);
    assert_eq!(vc("a", "1"), Ordering::Less);
    assert_eq!(vc("3.42", "3.5"), Ordering::Greater);
}

#[test]
fn filename_is_split_from_the_right() {
    let n = parse_filename("libstdc++-devel-14.2.0-4.58.x86_64.rpm").unwrap();
    assert_eq!(
        (
            n.name.as_str(),
            n.version.as_str(),
            n.release.as_str(),
            n.arch.as_str()
        ),
        ("libstdc++-devel", "14.2.0", "4.58", "x86_64")
    );
    assert!(parse_filename("noversion.rpm").is_none());
    assert!(parse_filename("a-1-2.x86_64.deb").is_none());
    assert!(parse_filename("a--2.x86_64.rpm").is_none());
}

#[test]
fn absorb_moves_a_download_and_leaves_a_link() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    let st = f.store.prepare(&f.root, &f.scope).unwrap();
    assert_eq!(st.absorbed, 1);
    assert_eq!(
        fs::read_to_string(f.stored("a-1-1.1.x86_64.rpm")).unwrap(),
        "A"
    );
    let link = f.cache().join("a-1-1.1.x86_64.rpm");
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(fs::read_to_string(link).unwrap(), "A");
}

#[test]
fn absorb_handles_a_read_only_download() {
    // Root-owned downloads cannot be changed by the user, but can be renamed.
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    let p = f.cache().join("a-1-1.1.x86_64.rpm");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(f.store.prepare(&f.root, &f.scope).unwrap().absorbed, 1);
    assert!(f.stored("a-1-1.1.x86_64.rpm").is_file());
}

#[test]
fn absorb_ignores_partial_downloads_and_repodata() {
    let f = fx();
    fs::create_dir_all(f.cache().join("tmp_123")).unwrap();
    fs::write(f.cache().join("tmp_123/x-1-1.noarch.rpm"), "partial").unwrap();
    fs::create_dir_all(f.cache().join("repodata")).unwrap();
    fs::write(f.cache().join("repodata/repomd.xml"), "x").unwrap();
    fs::write(f.cache().join("note.txt"), "x").unwrap();
    assert_eq!(
        f.store.prepare(&f.root, &f.scope).unwrap(),
        Stats::default()
    );
    assert!(f.cache().join("tmp_123/x-1-1.noarch.rpm").is_file());
    assert!(!f.store_dir.join(&*ID).join("note.txt").exists());
}

#[test]
fn a_redownload_replaces_the_stored_copy() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "old");
    fs::remove_file(f.cache().join("a-1-1.1.x86_64.rpm")).ok();
    f.download("a-1-1.1.x86_64.rpm", "new");
    f.store.prepare(&f.root, &f.scope).unwrap();
    assert_eq!(
        fs::read_to_string(f.stored("a-1-1.1.x86_64.rpm")).unwrap(),
        "new"
    );
}

#[test]
fn seed_links_a_second_root_to_the_same_file() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root, &f.scope).unwrap();
    let other = f.root.with_file_name("GBS-ROOT-2");
    let st = f.store.prepare(&other, &f.scope).unwrap();
    assert_eq!(st.seeded, 1);
    let link = other
        .join("local/cache")
        .join(&*ID)
        .join("a-1-1.1.x86_64.rpm");
    assert_eq!(fs::read_link(link).unwrap(), f.stored("a-1-1.1.x86_64.rpm"));
}

#[test]
fn seed_keeps_an_existing_real_file_and_drops_dangling_links() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "store");
    f.old("b-1-1.1.x86_64.rpm", "store");
    let gone = f.cache().join("c-1-1.1.x86_64.rpm");
    symlink(f.store_dir.join(&*ID).join("c-1-1.1.x86_64.rpm"), &gone).unwrap();
    // A real file appears between absorb and seed only via a racing build; here
    // a symlink to elsewhere stands in for an entry we must not replace.
    let other = f.cache().join("a-1-1.1.x86_64.rpm");
    symlink("/dev/null", &other).unwrap();
    f.store.prepare(&f.root, &f.scope).unwrap();
    assert_eq!(fs::read_link(&other).unwrap(), Path::new("/dev/null"));
    assert!(gone.symlink_metadata().is_err());
    assert!(f.cache().join("b-1-1.1.x86_64.rpm").exists());
}

#[test]
fn prune_keeps_the_newest_two_versions_per_name_and_arch() {
    let f = fx();
    for v in ["1.9", "1.10", "1.2", "1.11"] {
        f.old(&format!("a-{v}-1.1.x86_64.rpm"), v);
    }
    f.old("a-1.0-1.1.noarch.rpm", "other arch");
    f.old("b-1.0-1.1.x86_64.rpm", "other name");
    let st = f.store.finish(&f.root, &f.scope, 2, PRUNE_GRACE).unwrap();
    assert_eq!(st.pruned, 2);
    assert!(f.stored("a-1.11-1.1.x86_64.rpm").exists());
    assert!(f.stored("a-1.10-1.1.x86_64.rpm").exists());
    assert!(!f.stored("a-1.9-1.1.x86_64.rpm").exists());
    assert!(!f.stored("a-1.2-1.1.x86_64.rpm").exists());
    assert!(f.stored("a-1.0-1.1.noarch.rpm").exists());
    assert!(f.stored("b-1.0-1.1.x86_64.rpm").exists());
}

#[test]
fn prune_spares_recent_files() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "1");
    f.old("a-2-1.1.x86_64.rpm", "2");
    f.put("a-3-1.1.x86_64.rpm", "3", Duration::from_secs(60));
    f.put("a-0-1.1.x86_64.rpm", "0", Duration::from_secs(60));
    let st = f.store.finish(&f.root, &f.scope, 2, PRUNE_GRACE).unwrap();
    assert_eq!(st.pruned, 1);
    assert!(f.stored("a-0-1.1.x86_64.rpm").exists());
    assert!(!f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn finish_absorbs_before_pruning() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "1");
    f.old("a-2-1.1.x86_64.rpm", "2");
    f.download("a-3-1.1.x86_64.rpm", "3");
    let st = f
        .store
        .finish(&f.root, &f.scope, 2, Duration::ZERO)
        .unwrap();
    assert_eq!((st.absorbed, st.pruned), (1, 1));
    assert!(f.stored("a-3-1.1.x86_64.rpm").exists());
    assert!(!f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn a_missing_cache_dir_is_not_an_error() {
    let f = fx();
    let empty = f.root.with_file_name("none");
    assert_eq!(f.store.prepare(&empty, &f.scope).unwrap(), Stats::default());
    assert_eq!(
        f.store.finish(&empty, &f.scope, 2, PRUNE_GRACE).unwrap(),
        Stats::default()
    );
}

#[test]
fn an_unusable_store_path_is_reported_not_fatal() {
    let t = tempfile::tempdir().unwrap();
    let blocker = t.path().join("file");
    fs::write(&blocker, "").unwrap();
    let s = Store::new(blocker.join("store"));
    assert!(s.prepare(t.path(), &scope("p", &[URL])).is_err());
    best_effort("before build", s.prepare(t.path(), &scope("p", &[URL])));
}

#[test]
fn migrate_moves_files_without_linking_other_store_files_in() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    f.old("b-1-1.1.x86_64.rpm", "B");
    assert_eq!(f.store.migrate(&f.root).unwrap(), 1);
    assert!(f.stored("a-1-1.1.x86_64.rpm").is_file());
    assert!(f.cache().join("a-1-1.1.x86_64.rpm").is_symlink());
    // Unlike prepare, migrate does not populate the cache with the whole store.
    assert!(f
        .cache()
        .join("b-1-1.1.x86_64.rpm")
        .symlink_metadata()
        .is_err());
    assert_eq!(f.store.migrate(&f.root).unwrap(), 0);
}

#[test]
fn pending_counts_only_real_rpm_files() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "AAAA");
    f.download("b-1-1.1.x86_64.rpm", "BB");
    f.download("note.txt", "x");
    symlink("/dev/null", f.cache().join("c-1-1.1.x86_64.rpm")).unwrap();
    assert_eq!(pending(&f.root).unwrap(), (2, 6));
    assert_eq!(pending(&f.root.with_file_name("none")).unwrap(), (0, 0));
    f.store.migrate(&f.root).unwrap();
    assert_eq!(pending(&f.root).unwrap(), (0, 0));
}

#[test]
fn status_reports_size_and_old_versions_per_repository() {
    let f = fx();
    for v in ["1", "2", "3"] {
        f.old(&format!("a-{v}-1.1.x86_64.rpm"), "xx");
    }
    f.old("b-1-1.1.noarch.rpm", "yyy");
    let s = f.store.status(2).unwrap();
    assert_eq!(
        s.repos,
        vec![RepoStatus {
            id: ID.clone(),
            files: 4,
            bytes: 9,
            old: 1,
            profiles: vec![],
        }]
    );
    // status never deletes.
    assert!(f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn prune_honours_keep_and_grace() {
    let f = fx();
    for v in ["1", "2", "3"] {
        f.old(&format!("a-{v}-1.1.x86_64.rpm"), v);
    }
    f.put("a-0-1.1.x86_64.rpm", "0", Duration::from_secs(60));
    assert_eq!(f.store.prune(None, 1, PRUNE_GRACE, false).unwrap(), 2);
    assert!(f.stored("a-3-1.1.x86_64.rpm").exists());
    assert!(f.stored("a-0-1.1.x86_64.rpm").exists());
    assert_eq!(f.store.prune(None, 1, Duration::ZERO, false).unwrap(), 1);
    assert!(!f.stored("a-0-1.1.x86_64.rpm").exists());
}

fn ids(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

const URL2: &str = "http://repo.example/unified/packages/";

fn view(f: &Fx, profile: &str, url: &str) -> PathBuf {
    f.store_dir
        .join("profiles")
        .join(profile)
        .join(repo_id(url))
}

#[test]
fn profile_names_become_directory_names() {
    assert_eq!(profile_dir_name("profile.tizen_10_1"), "tizen_10_1");
    assert_eq!(profile_dir_name("a/b c"), "a_b_c");
    assert_eq!(profile_dir_name("../x"), "_x");
    assert_eq!(profile_dir_name(""), DEFAULT_PROFILE);
    assert_eq!(profile_dir_name("profile."), DEFAULT_PROFILE);
}

#[test]
fn a_profile_view_links_to_the_stored_files_and_names_its_repositories() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root, &f.scope).unwrap();
    let v = view(&f, "p1", URL);
    let link = v.join("a-1-1.1.x86_64.rpm");
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&link).unwrap(), "A");
    assert!(fs::read_link(&link).unwrap().is_relative());
    let manifest = fs::read_to_string(f.store_dir.join("profiles/p1/repos")).unwrap();
    assert_eq!(manifest, format!("{} {URL}\n", *ID));
}

#[test]
fn the_manifest_never_holds_credentials() {
    let f = fx();
    let s = scope("p1", &["https://user:secret@repo.example/base/"]);
    f.store.prepare(&f.root, &s).unwrap();
    let manifest = fs::read_to_string(f.store_dir.join("profiles/p1/repos")).unwrap();
    assert!(
        manifest.contains("https://repo.example/base/"),
        "{manifest}"
    );
    assert!(
        !manifest.contains("secret") && !manifest.contains("user"),
        "{manifest}"
    );
}

#[test]
fn a_root_only_gets_the_links_of_the_repositories_of_its_profile() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "A");
    let other_id = repo_id(URL2);
    fs::create_dir_all(f.store_dir.join(&other_id)).unwrap();
    fs::write(f.store_dir.join(&other_id).join("z-1-1.1.x86_64.rpm"), "Z").unwrap();
    let st = f.store.prepare(&f.root, &f.scope).unwrap();
    assert_eq!(st.seeded, 1);
    assert!(f.cache().join("a-1-1.1.x86_64.rpm").exists());
    assert!(!f.root.join("local/cache").join(&other_id).exists());
}

#[test]
fn two_profiles_share_one_file_per_repository() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root, &f.scope).unwrap();
    let b = scope("profile.p2", &[URL, URL2]);
    f.store
        .prepare(&f.root.with_file_name("ROOT-B"), &b)
        .unwrap();
    assert_eq!(ids(&f.store_dir.join(&*ID)), ["a-1-1.1.x86_64.rpm"]);
    assert!(view(&f, "p2", URL).join("a-1-1.1.x86_64.rpm").exists());
    assert!(view(&f, "p1", URL).join("a-1-1.1.x86_64.rpm").exists());
    assert_eq!(ids(&f.store_dir.join("profiles")), ["p1", "p2"]);
}

#[test]
fn old_versions_are_pruned_per_profile_and_survive_in_another_one() {
    let f = fx();
    for v in ["1", "2", "3"] {
        f.old(&format!("a-{v}-1.1.x86_64.rpm"), v);
    }
    let b = scope("p2", &[URL]);
    f.store.prepare(&f.root, &f.scope).unwrap();
    f.store
        .prepare(&f.root.with_file_name("ROOT-B"), &b)
        .unwrap();
    // p1 keeps only the newest version; p2 still keeps all three
    f.store.prune(Some("p1"), 1, PRUNE_GRACE, false).unwrap();
    assert_eq!(ids(&view(&f, "p1", URL)), ["a-3-1.1.x86_64.rpm"]);
    assert_eq!(ids(&view(&f, "p2", URL)).len(), 3);
    assert_eq!(ids(&f.store_dir.join(&*ID)).len(), 3);
    // once p2 prunes as well nobody keeps the old files
    let n = f.store.prune(Some("p2"), 1, PRUNE_GRACE, false).unwrap();
    assert_eq!(n, 2);
    assert_eq!(ids(&f.store_dir.join(&*ID)), ["a-3-1.1.x86_64.rpm"]);
}

#[test]
fn a_repository_a_profile_stopped_using_is_dropped_after_the_grace_period() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root, &f.scope).unwrap();
    // the profile moves to a newer snapshot URL
    let moved = scope("p1", &[URL2]);
    f.store.prepare(&f.root, &moved).unwrap();
    assert!(!view(&f, "p1", URL).exists());
    assert!(view(&f, "p1", URL2).is_dir());
    // recently used files stay, old ones go
    assert!(f.stored("a-1-1.1.x86_64.rpm").exists());
    let st = f.store.finish(&f.root, &moved, 2, PRUNE_GRACE).unwrap();
    assert_eq!(st.pruned, 1);
    assert!(!f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn a_repository_another_profile_uses_is_not_dropped() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "A");
    let b = scope("p2", &[URL]);
    f.store.prepare(&f.root, &f.scope).unwrap();
    f.store.prepare(&f.root, &b).unwrap();
    let moved = scope("p1", &[URL2]);
    f.store.prepare(&f.root, &moved).unwrap();
    let st = f.store.finish(&f.root, &moved, 2, PRUNE_GRACE).unwrap();
    assert_eq!(st.pruned, 0);
    assert!(f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn unclaimed_repositories_keep_the_old_rules_until_asked_to_go() {
    let f = fx();
    for v in ["1", "2", "3"] {
        f.old(&format!("a-{v}-1.1.x86_64.rpm"), v);
    }
    // no profile uses ID: the newest two versions stay
    let other = scope("p1", &[URL2]);
    f.store.prepare(&f.root, &other).unwrap();
    assert_eq!(f.store.prune(None, 2, PRUNE_GRACE, false).unwrap(), 1);
    // a profile-limited prune leaves unclaimed repositories alone
    assert_eq!(f.store.prune(Some("p1"), 0, PRUNE_GRACE, false).unwrap(), 0);
    assert_eq!(ids(&f.store_dir.join(&*ID)).len(), 2);
    assert_eq!(f.store.prune(None, 2, PRUNE_GRACE, true).unwrap(), 2);
    assert!(!f.store_dir.join(&*ID).exists());
}

#[test]
fn status_names_the_profiles_and_their_repositories() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "AA");
    f.store.prepare(&f.root, &f.scope).unwrap();
    let s = f.store.status(2).unwrap();
    assert_eq!(s.repos[0].profiles, ["p1"]);
    assert_eq!(s.profiles.len(), 1);
    assert_eq!(s.profiles[0].name, "p1");
    assert_eq!(s.profiles[0].repos, [(ID.clone(), URL.to_string())]);
    assert_eq!((s.profiles[0].files, s.profiles[0].bytes), (1, 2));
}

#[test]
fn the_profile_directory_is_not_taken_for_a_repository() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root, &f.scope).unwrap();
    // "profiles" and "p1" are not 32 hex digits: status lists only real repositories
    assert_eq!(f.store.status(2).unwrap().repos.len(), 1);
}
