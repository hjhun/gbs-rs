use super::*;
use std::os::unix::fs::PermissionsExt;

const ID: &str = "a1ef8c55250cb542842d7cf555564835";

struct Fx {
    _t: tempfile::TempDir,
    store: Store,
    store_dir: PathBuf,
    root: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let store_dir = t.path().join("GBS-RPM");
    let root = t.path().join("GBS-ROOT");
    fs::create_dir_all(root.join("local/cache").join(ID)).unwrap();
    Fx {
        store: Store::new(&store_dir),
        store_dir,
        root,
        _t: t,
    }
}

impl Fx {
    fn cache(&self) -> PathBuf {
        self.root.join("local/cache").join(ID)
    }
    fn download(&self, name: &str, body: &str) {
        fs::write(self.cache().join(name), body).unwrap();
    }
    fn stored(&self, name: &str) -> PathBuf {
        self.store_dir.join(ID).join(name)
    }
    fn put(&self, name: &str, body: &str, age: Duration) {
        fs::create_dir_all(self.store_dir.join(ID)).unwrap();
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
    let st = f.store.prepare(&f.root).unwrap();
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
    assert_eq!(f.store.prepare(&f.root).unwrap().absorbed, 1);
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
    assert_eq!(f.store.prepare(&f.root).unwrap(), Stats::default());
    assert!(f.cache().join("tmp_123/x-1-1.noarch.rpm").is_file());
    assert!(!f.store_dir.join(ID).join("note.txt").exists());
}

#[test]
fn a_redownload_replaces_the_stored_copy() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "old");
    fs::remove_file(f.cache().join("a-1-1.1.x86_64.rpm")).ok();
    f.download("a-1-1.1.x86_64.rpm", "new");
    f.store.prepare(&f.root).unwrap();
    assert_eq!(
        fs::read_to_string(f.stored("a-1-1.1.x86_64.rpm")).unwrap(),
        "new"
    );
}

#[test]
fn seed_links_a_second_root_to_the_same_file() {
    let f = fx();
    f.download("a-1-1.1.x86_64.rpm", "A");
    f.store.prepare(&f.root).unwrap();
    let other = f.root.with_file_name("GBS-ROOT-2");
    let st = f.store.prepare(&other).unwrap();
    assert_eq!(st.seeded, 1);
    let link = other
        .join("local/cache")
        .join(ID)
        .join("a-1-1.1.x86_64.rpm");
    assert_eq!(fs::read_link(link).unwrap(), f.stored("a-1-1.1.x86_64.rpm"));
}

#[test]
fn seed_keeps_an_existing_real_file_and_drops_dangling_links() {
    let f = fx();
    f.old("a-1-1.1.x86_64.rpm", "store");
    f.old("b-1-1.1.x86_64.rpm", "store");
    let gone = f.cache().join("c-1-1.1.x86_64.rpm");
    symlink(f.store_dir.join(ID).join("c-1-1.1.x86_64.rpm"), &gone).unwrap();
    // A real file appears between absorb and seed only via a racing build; here
    // a symlink to elsewhere stands in for an entry we must not replace.
    let other = f.cache().join("a-1-1.1.x86_64.rpm");
    symlink("/dev/null", &other).unwrap();
    f.store.prepare(&f.root).unwrap();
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
    let st = f.store.finish(&f.root, 2, PRUNE_GRACE).unwrap();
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
    let st = f.store.finish(&f.root, 2, PRUNE_GRACE).unwrap();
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
    let st = f.store.finish(&f.root, 2, Duration::ZERO).unwrap();
    assert_eq!((st.absorbed, st.pruned), (1, 1));
    assert!(f.stored("a-3-1.1.x86_64.rpm").exists());
    assert!(!f.stored("a-1-1.1.x86_64.rpm").exists());
}

#[test]
fn a_missing_cache_dir_is_not_an_error() {
    let f = fx();
    let empty = f.root.with_file_name("none");
    assert_eq!(f.store.prepare(&empty).unwrap(), Stats::default());
    assert_eq!(
        f.store.finish(&empty, 2, PRUNE_GRACE).unwrap(),
        Stats::default()
    );
}

#[test]
fn an_unusable_store_path_is_reported_not_fatal() {
    let t = tempfile::tempdir().unwrap();
    let blocker = t.path().join("file");
    fs::write(&blocker, "").unwrap();
    let s = Store::new(blocker.join("store"));
    assert!(s.prepare(t.path()).is_err());
    best_effort("before build", s.prepare(t.path()));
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
        s,
        vec![RepoStatus {
            id: ID.into(),
            files: 4,
            bytes: 9,
            old: 1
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
    assert_eq!(f.store.prune(1, PRUNE_GRACE).unwrap(), 2);
    assert!(f.stored("a-3-1.1.x86_64.rpm").exists());
    assert!(f.stored("a-0-1.1.x86_64.rpm").exists());
    assert_eq!(f.store.prune(1, Duration::ZERO).unwrap(), 1);
    assert!(!f.stored("a-0-1.1.x86_64.rpm").exists());
}
