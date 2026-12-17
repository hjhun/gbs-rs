//! Shared store for downloaded binary RPMs.
//!
//! obs-build's `init_buildsystem` caches downloads per build root, in
//! `<root>/local/cache/<md5(repo url)>/<name-ver-rel.arch>.rpm`, and reuses an
//! entry only when the repository still lists the same package id. With several
//! build roots every root downloads its own copy. This module moves finished
//! downloads into one store and links them back into each root, so a package
//! is fetched once per version. obs-build is not modified: a link whose target
//! does not match is removed by obs-build and downloaded again.
//!
//! `repodata/` stays per root because `createrepomddeps` rewrites it in place.
use crate::log;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Versions kept per package name and architecture.
pub const KEEP_VERSIONS: usize = 2;
/// Files younger than this are never pruned: another build root may be using them.
pub const PRUNE_GRACE: Duration = Duration::from_secs(24 * 3600);

/// What one step changed.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct Stats {
    /// RPMs moved from a build root into the store.
    pub absorbed: usize,
    /// Links created in the build root.
    pub seeded: usize,
    /// RPMs removed from the store.
    pub pruned: usize,
}

/// A store directory and the build root cache it serves.
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Uses `root` as the store; it is created on first use.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Store { root: root.into() }
    }

    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.root)?;
        let f = File::create(self.root.join(".lock"))?;
        f.lock()?;
        Ok(f)
    }

    /// Before a build: absorb leftovers, then link every stored RPM into the cache of `build_root`.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn prepare(&self, build_root: &Path) -> io::Result<Stats> {
        let _lock = self.lock()?;
        let cache = build_root.join("local/cache");
        let absorbed = self.absorb_locked(&cache)?;
        let seeded = self.seed_locked(&cache)?;
        Ok(Stats {
            absorbed,
            seeded,
            pruned: 0,
        })
    }

    /// After a build: absorb new downloads, then drop old versions.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn finish(&self, build_root: &Path, keep: usize, grace: Duration) -> io::Result<Stats> {
        let _lock = self.lock()?;
        let absorbed = self.absorb_locked(&build_root.join("local/cache"))?;
        let pruned = self.prune_locked(keep, grace)?;
        Ok(Stats {
            absorbed,
            seeded: 0,
            pruned,
        })
    }

    /// Moves regular `*.rpm` files out of the cache and leaves a link behind.
    fn absorb_locked(&self, cache: &Path) -> io::Result<usize> {
        let mut n = 0;
        for (id, dir) in subdirs(cache)? {
            for (name, path) in files(&dir, |m| m.is_file())? {
                if !is_rpm(&name) {
                    continue;
                }
                let dest_dir = self.root.join(&id);
                fs::create_dir_all(&dest_dir)?;
                let dest = dest_dir.join(&name);
                match move_file(&path, &dest) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
                symlink(&dest, &path)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Links stored RPMs into the cache and removes links whose target is gone.
    fn seed_locked(&self, cache: &Path) -> io::Result<usize> {
        for (_, dir) in subdirs(cache)? {
            for (_, link) in files(&dir, |m| m.is_symlink())? {
                if !link.exists() {
                    let _ = fs::remove_file(&link);
                }
            }
        }
        let mut n = 0;
        for (id, dir) in subdirs(&self.root)? {
            let dest_dir = cache.join(&id);
            for (name, path) in files(&dir, |m| m.is_file())? {
                if !is_rpm(&name) {
                    continue;
                }
                fs::create_dir_all(&dest_dir)?;
                let link = dest_dir.join(&name);
                if link.symlink_metadata().is_ok() {
                    continue;
                }
                symlink(&path, &link)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Moves downloads out of `build_root`'s cache without linking anything back.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn migrate(&self, build_root: &Path) -> io::Result<usize> {
        let _lock = self.lock()?;
        self.absorb_locked(&build_root.join("local/cache"))
    }

    /// Removes old versions; see [`Store::finish`] for the rules.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn prune(&self, keep: usize, grace: Duration) -> io::Result<usize> {
        let _lock = self.lock()?;
        self.prune_locked(keep, grace)
    }

    /// Size of the store and how many files `prune(keep, ..)` would consider old.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn status(&self, keep: usize) -> io::Result<Vec<RepoStatus>> {
        let _lock = self.lock()?;
        let mut out = vec![];
        for (id, dir) in subdirs(&self.root)? {
            let mut st = RepoStatus {
                id,
                files: 0,
                bytes: 0,
                old: 0,
            };
            for versions in versions_by_package(&dir)? {
                for (i, v) in versions.iter().enumerate() {
                    st.files += 1;
                    st.bytes += fs::metadata(&v.path)?.len();
                    st.old += usize::from(i >= keep);
                }
            }
            out.push(st);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Keeps the newest `keep` versions of each name and arch; older files
    /// survive while younger than `grace`.
    fn prune_locked(&self, keep: usize, grace: Duration) -> io::Result<usize> {
        let now = SystemTime::now();
        let mut n = 0;
        for (_, dir) in subdirs(&self.root)? {
            for versions in versions_by_package(&dir)? {
                for v in versions.into_iter().skip(keep) {
                    let age = now.duration_since(v.mtime).unwrap_or_default();
                    if age >= grace && fs::remove_file(&v.path).is_ok() {
                        n += 1;
                    }
                }
            }
        }
        Ok(n)
    }
}

/// RPMs in one repository directory of the store.
#[derive(Debug, PartialEq, Eq)]
pub struct RepoStatus {
    /// Directory name (md5 of the repository URL).
    pub id: String,
    pub files: usize,
    pub bytes: u64,
    /// Files beyond the newest versions that a prune would consider.
    pub old: usize,
}

/// Real (not yet absorbed) RPM files cached in `build_root`: count and bytes.
///
/// # Errors
/// Fails on I/O errors other than a missing cache directory.
pub fn pending(build_root: &Path) -> io::Result<(usize, u64)> {
    let (mut n, mut bytes) = (0, 0);
    for (_, dir) in subdirs(&build_root.join("local/cache"))? {
        for (name, path) in files(&dir, |m| m.is_file())? {
            if is_rpm(&name) {
                n += 1;
                bytes += fs::metadata(&path)?.len();
            }
        }
    }
    Ok((n, bytes))
}

/// The RPMs of one repository directory grouped by (name, arch), newest first.
fn versions_by_package(dir: &Path) -> io::Result<Vec<Vec<Stored>>> {
    let now = SystemTime::now();
    let mut groups: BTreeMap<(String, String), Vec<Stored>> = BTreeMap::new();
    for (name, path) in files(dir, |m| m.is_file())? {
        let Some(nvr) = parse_filename(&name) else {
            continue;
        };
        let mtime = fs::metadata(&path)?.modified().unwrap_or(now);
        groups
            .entry((nvr.name.clone(), nvr.arch.clone()))
            .or_default()
            .push(Stored { nvr, path, mtime });
    }
    Ok(groups
        .into_values()
        .map(|mut versions| {
            versions.sort_by(|a, b| {
                rpmvercmp(&b.nvr.version, &a.nvr.version)
                    .then_with(|| rpmvercmp(&b.nvr.release, &a.nvr.release))
                    .then_with(|| b.mtime.cmp(&a.mtime))
            });
            versions
        })
        .collect())
}

/// A stored RPM considered for pruning.
struct Stored {
    nvr: Nvr,
    path: PathBuf,
    mtime: SystemTime,
}

/// Runs a store step; a failure is reported but never fails the build.
///
/// A failure is logged at info level on purpose: it is a cache problem, not a
/// build diagnostic, and tools that audit build logs count `warning:` lines.
pub fn best_effort(what: &str, r: io::Result<Stats>) {
    match r {
        Ok(s) => log::info(&format!(
            "rpm store {what}: absorbed {}, linked {}, pruned {}",
            s.absorbed, s.seeded, s.pruned
        )),
        Err(e) => log::info(&format!(
            "rpm store {what} skipped: {e}; building without it"
        )),
    }
}

fn is_rpm(name: &str) -> bool {
    name.ends_with(".rpm")
}

fn subdirs(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = vec![];
    for e in rd {
        let e = e?;
        if e.file_type()?.is_dir() {
            out.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
    }
    Ok(out)
}

fn files(dir: &Path, keep: impl Fn(&fs::Metadata) -> bool) -> io::Result<Vec<(String, PathBuf)>> {
    let mut out = vec![];
    for e in fs::read_dir(dir)? {
        let e = e?;
        if let Ok(m) = e.path().symlink_metadata() {
            if keep(&m) {
                out.push((e.file_name().to_string_lossy().into_owned(), e.path()));
            }
        }
    }
    Ok(out)
}

/// Atomic rename; copies through a temporary name when the store is on another file system.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let tmp = to.with_extension("rpm.part");
            fs::copy(from, &tmp)?;
            fs::rename(&tmp, to)?;
            fs::remove_file(from)
        }
        r => r,
    }
}

/// Fields of `name-version-release.arch.rpm`.
#[derive(Debug, PartialEq, Eq)]
pub struct Nvr {
    pub name: String,
    pub version: String,
    pub release: String,
    pub arch: String,
}

/// Splits a binary RPM file name; `None` if it does not have that shape.
pub fn parse_filename(file: &str) -> Option<Nvr> {
    let stem = file.strip_suffix(".rpm")?;
    let (rest, arch) = stem.rsplit_once('.')?;
    let (rest, release) = rest.rsplit_once('-')?;
    let (name, version) = rest.rsplit_once('-')?;
    if [name, version, release, arch].iter().any(|p| p.is_empty()) {
        return None;
    }
    Some(Nvr {
        name: name.into(),
        version: version.into(),
        release: release.into(),
        arch: arch.into(),
    })
}

/// RPM version comparison (`rpmvercmp`), including `~` and `^`.
pub fn rpmvercmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    let skip = |s: &mut &[u8]| {
        while let Some(c) = s.first() {
            if c.is_ascii_alphanumeric() || *c == b'~' || *c == b'^' {
                break;
            }
            *s = &s[1..];
        }
    };
    while !a.is_empty() || !b.is_empty() {
        skip(&mut a);
        skip(&mut b);
        match (a.first(), b.first()) {
            (Some(b'~'), _) | (_, Some(b'~')) => {
                if a.first() != Some(&b'~') {
                    return Ordering::Greater;
                }
                if b.first() != Some(&b'~') {
                    return Ordering::Less;
                }
                (a, b) = (&a[1..], &b[1..]);
                continue;
            }
            (Some(b'^'), _) | (_, Some(b'^')) => {
                if a.is_empty() {
                    return Ordering::Less;
                }
                if b.is_empty() {
                    return Ordering::Greater;
                }
                if a[0] != b'^' {
                    return Ordering::Greater;
                }
                if b[0] != b'^' {
                    return Ordering::Less;
                }
                (a, b) = (&a[1..], &b[1..]);
                continue;
            }
            _ => {}
        }
        if a.is_empty() || b.is_empty() {
            break;
        }
        let digits = a[0].is_ascii_digit();
        let take = |s: &[u8]| {
            s.iter()
                .take_while(|c| {
                    if digits {
                        c.is_ascii_digit()
                    } else {
                        c.is_ascii_alphabetic()
                    }
                })
                .count()
        };
        let (la, lb) = (take(a), take(b));
        if la == 0 {
            return Ordering::Less;
        }
        if lb == 0 {
            return if digits {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let (mut sa, mut sb) = (&a[..la], &b[..lb]);
        if digits {
            while sa.len() > 1 && sa[0] == b'0' {
                sa = &sa[1..];
            }
            while sb.len() > 1 && sb[0] == b'0' {
                sb = &sb[1..];
            }
            if sa.len() != sb.len() {
                return sa.len().cmp(&sb.len());
            }
        }
        match sa.cmp(sb) {
            Ordering::Equal => {}
            o => return o,
        }
        (a, b) = (&a[la..], &b[lb..]);
    }
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (false, _) => Ordering::Greater,
        _ => Ordering::Less,
    }
}

#[cfg(test)]
mod tests;
