//! `gbs-rs rpm-store`: inspect and maintain the shared RPM store.
use crate::cli::{RpmStoreAction, RpmStoreArgs};
use crate::conf::Config;
use crate::error::{gbs, Result};
use crate::log;
use crate::rpm_store::{self, Store, KEEP_VERSIONS};
use crate::util::{abspath, expanduser, s};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The configured store directory.
///
/// # Errors
/// Fails if `[general] rpm_cache` is empty (store disabled).
pub fn store_dir(conf: &Config) -> Result<PathBuf> {
    let dir = conf.get("general", "rpm_cache").unwrap_or_default();
    let dir = dir.trim();
    if dir.is_empty() {
        return gbs("the RPM store is disabled: [general] rpm_cache is empty");
    }
    Ok(abspath(expanduser(dir)))
}

/// Build roots next to the usual ones: `~/GBS-ROOT` and `~/GBS-ROOT-*`.
fn default_roots() -> Vec<PathBuf> {
    let home = PathBuf::from(expanduser("~"));
    let mut roots: Vec<PathBuf> = std::fs::read_dir(&home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            (n == "GBS-ROOT" || n.starts_with("GBS-ROOT-")) && e.path().join("local/cache").is_dir()
        })
        .map(|e| e.path())
        .collect();
    roots.sort();
    roots
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
}

fn status(store: &Store, dir: &Path) -> Result<()> {
    log::info(&format!("rpm store: {}", dir.display()));
    let st = store.status(KEEP_VERSIONS)?;
    let (mut files, mut bytes, mut old) = (0, 0, 0);
    for r in &st.repos {
        let users = if r.profiles.is_empty() {
            "no profile".to_string()
        } else {
            r.profiles.join(", ")
        };
        log::info(&format!(
            "  {}: {} files, {}, {} older than the newest {KEEP_VERSIONS} ({users})",
            r.id,
            r.files,
            mib(r.bytes),
            r.old
        ));
        files += r.files;
        bytes += r.bytes;
        old += r.old;
    }
    log::info(&format!(
        "total: {files} files, {}, {old} prunable",
        mib(bytes)
    ));
    for p in &st.profiles {
        log::info(&format!(
            "profile {}: {} files, {}, {} older than the newest {KEEP_VERSIONS}",
            p.name,
            p.files,
            mib(p.bytes),
            p.old
        ));
        for (id, url) in &p.repos {
            log::info(&format!("    {id} {url}"));
        }
    }
    Ok(())
}

fn migrate(store: &Store, roots: Vec<PathBuf>, dry_run: bool) -> Result<()> {
    let roots = if roots.is_empty() {
        default_roots()
    } else {
        roots.iter().map(abspath).collect()
    };
    if roots.is_empty() {
        return gbs("no build roots found; give them as arguments");
    }
    let (mut files, mut bytes) = (0, 0);
    for root in &roots {
        let (n, b) = rpm_store::pending(root)?;
        let moved = if dry_run { 0 } else { store.migrate(root)? };
        log::info(&format!(
            "{}: {} RPMs ({}) {}",
            s(root),
            n,
            mib(b),
            if dry_run {
                "would be moved"
            } else if moved == n {
                "moved"
            } else {
                "found, moved only what was still there"
            }
        ));
        files += n;
        bytes += b;
    }
    log::info(&format!(
        "{} {files} RPMs ({}) from {} build roots",
        if dry_run { "would move" } else { "processed" },
        mib(bytes),
        roots.len()
    ));
    Ok(())
}

/// `gbs-rs rpm-store` entry point.
///
/// # Errors
/// Fails if the store is disabled or cannot be read or written.
pub fn main(conf: &Config, args: RpmStoreArgs) -> Result<()> {
    let dir = store_dir(conf)?;
    let store = Store::new(&dir);
    match args.action {
        RpmStoreAction::Status => status(&store, &dir),
        RpmStoreAction::Migrate { roots, dry_run } => migrate(&store, roots, dry_run),
        RpmStoreAction::Prune {
            keep,
            grace_hours,
            profile,
            unused_repos,
        } => {
            let profile = profile.map(|p| crate::rpm_store::profile_dir_name(&p));
            let n = store.prune(
                profile.as_deref(),
                keep,
                Duration::from_secs(grace_hours * 3600),
                unused_repos,
            )?;
            log::info(&format!("pruned {n} RPMs from {}", dir.display()));
            Ok(())
        }
    }
}
