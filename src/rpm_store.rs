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
use std::collections::{BTreeMap, HashSet};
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

/// Marks a repository directory whose last profile moved on.
const ABANDONED: &str = ".abandoned";

/// Name of the view used when a build has no profile.
pub const DEFAULT_PROFILE: &str = "_default";

/// Directory name of a repository in the store and in a build root's cache:
/// the md5 of the URL exactly as obs-build is given it.
#[must_use]
pub fn repo_id(url: &str) -> String {
    use md5::{Digest, Md5};
    format!("{:x}", Md5::digest(url.as_bytes()))
}

fn is_repo_id(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// A profile section name as a directory name (`profile.tizen` becomes `tizen`).
#[must_use]
pub fn profile_dir_name(name: &str) -> String {
    let n = name.strip_prefix("profile.").unwrap_or(name);
    let n: String = n
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let n = n.trim_start_matches('.');
    if n.is_empty() {
        DEFAULT_PROFILE.into()
    } else {
        n.into()
    }
}

/// The repositories of one build, without credentials, for the profile's manifest.
fn display_url(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (auth, tail) = rest.split_once('/').map_or((rest, ""), |(a, t)| (a, t));
            let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
            if tail.is_empty() && !rest.contains('/') {
                format!("{scheme}://{host}")
            } else {
                format!("{scheme}://{host}/{tail}")
            }
        }
        None => url.to_string(),
    }
}

/// The profile a build belongs to and the repositories it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Directory name of the profile's view.
    pub profile: String,
    /// (repository id, URL without credentials), without duplicates.
    pub repos: Vec<(String, String)>,
}

impl Scope {
    /// `profile` is the profile section name (may be empty), `urls` the
    /// `--repository` values the build runs with.
    #[must_use]
    pub fn new(profile: &str, urls: &[String]) -> Self {
        let mut repos: Vec<(String, String)> = Vec::new();
        for u in urls {
            let id = repo_id(u);
            if !repos.iter().any(|(i, _)| *i == id) {
                repos.push((id, display_url(u)));
            }
        }
        Scope {
            profile: profile_dir_name(profile),
            repos,
        }
    }

    fn has(&self, id: &str) -> bool {
        self.repos.iter().any(|(i, _)| i == id)
    }
}

/// A profile and the (repository id, URL) pairs it uses.
type ProfileRepos = (String, Vec<(String, String)>);

/// A store directory and the build root cache it serves.
///
/// Layout: `<store>/<repo id>/<rpm>` holds the files (one copy per repository
/// URL); `<store>/profiles/<profile>/` holds a manifest (`repos`) and, per
/// repository of the profile, links to the files the profile keeps. A file
/// stays while some profile links to it.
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

    fn profiles_dir(&self) -> PathBuf {
        self.root.join("profiles")
    }

    /// Repository directories of the store (not the profile views).
    fn pool_dirs(&self) -> io::Result<Vec<(String, PathBuf)>> {
        Ok(subdirs(&self.root)?
            .into_iter()
            .filter(|(id, _)| is_repo_id(id))
            .collect())
    }

    /// Before a build: absorb leftovers, record the profile's repositories,
    /// then link the profile's stored RPMs into the cache of `build_root`.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn prepare(&self, build_root: &Path, scope: &Scope) -> io::Result<Stats> {
        let _lock = self.lock()?;
        let cache = build_root.join("local/cache");
        let absorbed = self.absorb_locked(&cache)?;
        self.register_locked(scope)?;
        let seeded = self.seed_locked(&cache, scope)?;
        Ok(Stats {
            absorbed,
            seeded,
            pruned: 0,
        })
    }

    /// After a build: absorb new downloads, then drop old versions of the
    /// profile and files no profile keeps.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn finish(
        &self,
        build_root: &Path,
        scope: &Scope,
        keep: usize,
        grace: Duration,
    ) -> io::Result<Stats> {
        let _lock = self.lock()?;
        let absorbed = self.absorb_locked(&build_root.join("local/cache"))?;
        self.register_locked(scope)?;
        let pruned = self.prune_locked(Some(&scope.profile), keep, grace, false)?;
        Ok(Stats {
            absorbed,
            seeded: 0,
            pruned,
        })
    }

    /// Writes the manifest of `scope`, drops the view of repositories the
    /// profile no longer uses and links every stored file of its repositories.
    fn register_locked(&self, scope: &Scope) -> io::Result<()> {
        let pdir = self.profiles_dir().join(&scope.profile);
        fs::create_dir_all(&pdir)?;
        let manifest: String = scope
            .repos
            .iter()
            .map(|(id, url)| format!("{id} {url}\n"))
            .collect();
        let path = pdir.join("repos");
        if fs::read_to_string(&path).ok().as_deref() != Some(&manifest) {
            let tmp = pdir.join("repos.tmp");
            fs::write(&tmp, &manifest)?;
            fs::rename(&tmp, &path)?;
        }
        let others = self.profiles()?;
        for (id, dir) in subdirs(&pdir)? {
            if !scope.has(&id) {
                fs::remove_dir_all(dir)?;
                // nobody else uses the repository any more: let a prune remove its files
                let shared = others
                    .iter()
                    .any(|(p, repos)| *p != scope.profile && repos.iter().any(|(i, _)| *i == id));
                if !shared && self.root.join(&id).is_dir() {
                    let _ = File::create(self.root.join(&id).join(ABANDONED));
                }
            }
        }
        for (id, _) in &scope.repos {
            let pool = self.root.join(id);
            let _ = fs::remove_file(pool.join(ABANDONED));
            let view = pdir.join(id);
            fs::create_dir_all(&view)?;
            for (_, link) in files(&view, |m| m.is_symlink())? {
                if !link.exists() {
                    let _ = fs::remove_file(link);
                }
            }
            for (name, _) in files(&pool, |m| m.is_file()).unwrap_or_default() {
                if !is_rpm(&name) {
                    continue;
                }
                let link = view.join(&name);
                if link.symlink_metadata().is_err() {
                    symlink(Path::new("../../..").join(id).join(&name), &link)?;
                }
            }
        }
        Ok(())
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

    /// Links the profile's stored RPMs into the cache and removes links whose target is gone.
    fn seed_locked(&self, cache: &Path, scope: &Scope) -> io::Result<usize> {
        for (_, dir) in subdirs(cache)? {
            for (_, link) in files(&dir, |m| m.is_symlink())? {
                if !link.exists() {
                    let _ = fs::remove_file(&link);
                }
            }
        }
        let mut n = 0;
        for (id, dir) in self.pool_dirs()? {
            if !scope.has(&id) {
                continue;
            }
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

    /// Removes old versions: of `profile` (all profiles if `None`) from its
    /// view, then files no profile keeps; with `unused` also the repositories
    /// no profile uses. See [`Store::finish`] for the rules.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn prune(
        &self,
        profile: Option<&str>,
        keep: usize,
        grace: Duration,
        unused: bool,
    ) -> io::Result<usize> {
        let _lock = self.lock()?;
        self.prune_locked(profile, keep, grace, unused)
    }

    /// Profile names with a view, and the repository ids each of them uses.
    fn profiles(&self) -> io::Result<Vec<ProfileRepos>> {
        let mut out = vec![];
        for (name, dir) in subdirs(&self.profiles_dir())? {
            let repos = fs::read_to_string(dir.join("repos")).unwrap_or_default();
            let repos = repos
                .lines()
                .filter_map(|l| l.split_once(' '))
                .map(|(i, u)| (i.to_string(), u.to_string()))
                .collect();
            out.push((name, repos));
        }
        out.sort();
        Ok(out)
    }

    fn prune_locked(
        &self,
        profile: Option<&str>,
        keep: usize,
        grace: Duration,
        unused: bool,
    ) -> io::Result<usize> {
        let now = SystemTime::now();
        let profiles = self.profiles()?;
        let mut n = 0;
        // 1. each profile keeps the newest versions of what it uses
        for (name, repos) in &profiles {
            if profile.is_some_and(|p| p != name) {
                continue;
            }
            for (id, _) in repos {
                let view = self.profiles_dir().join(name).join(id);
                for versions in versions_by_package(&view, true)? {
                    for v in versions.into_iter().skip(keep) {
                        let age = now.duration_since(v.mtime).unwrap_or_default();
                        if age >= grace {
                            let _ = fs::remove_file(&v.path);
                        }
                    }
                }
            }
        }
        // 2. a file of a repository some profile uses goes when no profile keeps it
        let used: HashSet<&str> = profiles
            .iter()
            .flat_map(|(_, r)| r.iter().map(|(i, _)| i.as_str()))
            .collect();
        let mut kept: HashSet<(String, String)> = HashSet::new();
        for (name, repos) in &profiles {
            for (id, _) in repos {
                let view = self.profiles_dir().join(name).join(id);
                for (f, link) in files(&view, |m| m.is_symlink()).unwrap_or_default() {
                    if link.exists() {
                        kept.insert((id.clone(), f));
                    }
                }
            }
        }
        for (id, dir) in self.pool_dirs()? {
            if used.contains(id.as_str()) {
                for (name, path) in files(&dir, |m| m.is_file())? {
                    if !is_rpm(&name) || kept.contains(&(id.clone(), name)) {
                        continue;
                    }
                    let age = now
                        .duration_since(fs::metadata(&path)?.modified().unwrap_or(now))
                        .unwrap_or_default();
                    if age >= grace && fs::remove_file(&path).is_ok() {
                        n += 1;
                    }
                }
            } else if unused || dir.join(ABANDONED).exists() {
                for (name, path) in files(&dir, |m| m.is_file())? {
                    let age = now
                        .duration_since(fs::metadata(&path)?.modified().unwrap_or(now))
                        .unwrap_or_default();
                    if is_rpm(&name) && age >= grace && fs::remove_file(&path).is_ok() {
                        n += 1;
                    }
                }
                let left = files(&dir, |m| m.is_file())?
                    .iter()
                    .any(|(name, _)| is_rpm(name));
                if !left {
                    let _ = fs::remove_file(dir.join(ABANDONED));
                    let _ = fs::remove_dir(&dir);
                }
            } else if profile.is_none() {
                // no profile has claimed this repository yet: old behaviour
                for versions in versions_by_package(&dir, false)? {
                    for v in versions.into_iter().skip(keep) {
                        let age = now.duration_since(v.mtime).unwrap_or_default();
                        if age >= grace && fs::remove_file(&v.path).is_ok() {
                            n += 1;
                        }
                    }
                }
            }
        }
        Ok(n)
    }

    /// Size of the store, per repository and per profile; `keep` marks how many
    /// versions a prune would keep.
    ///
    /// # Errors
    /// Fails on I/O errors other than a file vanishing underneath us.
    pub fn status(&self, keep: usize) -> io::Result<StoreStatus> {
        let _lock = self.lock()?;
        let profiles = self.profiles()?;
        let mut repos = vec![];
        for (id, dir) in self.pool_dirs()? {
            let mut st = RepoStatus {
                id: id.clone(),
                files: 0,
                bytes: 0,
                old: 0,
                profiles: profiles
                    .iter()
                    .filter(|(_, r)| r.iter().any(|(i, _)| *i == id))
                    .map(|(p, _)| p.clone())
                    .collect(),
            };
            for versions in versions_by_package(&dir, false)? {
                for (i, v) in versions.iter().enumerate() {
                    st.files += 1;
                    st.bytes += fs::metadata(&v.path)?.len();
                    st.old += usize::from(i >= keep);
                }
            }
            repos.push(st);
        }
        repos.sort_by(|a, b| a.id.cmp(&b.id));
        let mut out = vec![];
        for (name, rs) in profiles {
            let mut st = ProfileStatus {
                name: name.clone(),
                repos: rs.clone(),
                files: 0,
                bytes: 0,
                old: 0,
            };
            for (id, _) in &rs {
                let view = self.profiles_dir().join(&name).join(id);
                for versions in versions_by_package(&view, true)? {
                    for (i, v) in versions.iter().enumerate() {
                        st.files += 1;
                        st.bytes += fs::metadata(&v.path)?.len();
                        st.old += usize::from(i >= keep);
                    }
                }
            }
            out.push(st);
        }
        Ok(StoreStatus {
            repos,
            profiles: out,
        })
    }
}

/// What `rpm-store status` reports.
#[derive(Debug, PartialEq, Eq)]
pub struct StoreStatus {
    pub repos: Vec<RepoStatus>,
    pub profiles: Vec<ProfileStatus>,
}

/// RPMs one profile keeps.
#[derive(Debug, PartialEq, Eq)]
pub struct ProfileStatus {
    pub name: String,
    /// (repository id, URL without credentials)
    pub repos: Vec<(String, String)>,
    pub files: usize,
    pub bytes: u64,
    /// Files beyond the newest versions that a prune would consider.
    pub old: usize,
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
    /// Profiles that use this repository.
    pub profiles: Vec<String>,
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
fn versions_by_package(dir: &Path, links: bool) -> io::Result<Vec<Vec<Stored>>> {
    let now = SystemTime::now();
    let mut groups: BTreeMap<(String, String), Vec<Stored>> = BTreeMap::new();
    for (name, path) in files(dir, |m| m.is_file() || (links && m.is_symlink()))? {
        let Some(nvr) = parse_filename(&name) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(now);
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
