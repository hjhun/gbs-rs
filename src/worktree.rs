//! Support for building from `git worktree` checkouts.
use crate::error::{gbs, Result};
use crate::git::Repo;
use std::path::Path;

/// True if `path` is a linked worktree (its `.git` is a file).
pub fn is_worktree(path: &Path) -> bool {
    path.join(".git").is_file()
}

/// A readable name for what is checked out at `path`: branch, tag, branch at
/// the same commit, or short hash, in that order.
pub fn branch_name(path: &Path) -> Option<String> {
    let repo = Repo {
        path: path.to_path_buf(),
    };
    let first = |out: String| Some(out.trim().to_string()).filter(|s| !s.is_empty());
    if let Some(b) = repo
        .try_out(&["rev-parse", "--abbrev-ref", "HEAD"])
        .and_then(first)
        .filter(|b| b != "HEAD")
    {
        return Some(b);
    }
    if let Some(tags) = repo.try_out(&["tag", "--points-at", "HEAD"]) {
        let best = tags
            .lines()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .min_by_key(|t| t.len());
        if let Some(t) = best {
            return Some(t.to_string());
        }
    }
    if let Some(out) = repo.try_out(&["branch", "--points-at", "HEAD"]) {
        let found = out
            .lines()
            .filter(|l| !l.contains("(no branch)") && !l.to_lowercase().contains("detached"))
            .map(|l| l.trim().trim_start_matches(['*', '+', ' ']))
            .find(|l| !l.is_empty());
        if let Some(b) = found {
            return Some(b.to_string());
        }
    }
    repo.try_out(&["rev-parse", "--short", "HEAD"])
        .and_then(first)
}

/// Checks that `path` exists and is a git checkout.
///
/// # Errors
/// Fails if the path is missing or has no `.git`.
pub fn validate(path: &Path) -> Result<()> {
    if !path.exists() {
        return gbs(format!("worktree path does not exist: {}", path.display()));
    }
    if !path.join(".git").exists() {
        return gbs(format!("path is not a git repository: {}", path.display()));
    }
    Ok(())
}

/// Build root for a worktree: `<base>-<branch>/`.
///
/// ```
/// assert_eq!(gbs_rs::worktree::buildroot("/r/GBS-ROOT/", "feat/x").unwrap(), "/r/GBS-ROOT-feat-x/");
/// ```
///
/// # Errors
/// Fails if `branch` is empty.
pub fn buildroot(base: &str, branch: &str) -> Result<String> {
    if branch.is_empty() {
        return gbs("branch_name cannot be empty string for get_worktree_buildroot");
    }
    Ok(format!(
        "{}-{}/",
        base.trim_end_matches('/'),
        branch.replace(['/', ':', '\\'], "-")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn git(dir: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(st.status.success(), "{args:?}");
    }
    #[test]
    fn names_branch_tag_and_hash() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["commit", "-q", "--allow-empty", "-m", "one"]);
        assert_eq!(branch_name(p).as_deref(), Some("main"));
        git(p, &["checkout", "-q", "--detach"]);
        assert_eq!(branch_name(p).as_deref(), Some("main"));
        git(p, &["tag", "v1"]);
        assert_eq!(branch_name(p).as_deref(), Some("v1"));
        git(p, &["tag", "-d", "v1"]);
        git(p, &["commit", "-q", "--allow-empty", "-m", "two"]);
        assert!(branch_name(p).unwrap().len() >= 7);
        assert!(validate(p).is_ok() && !is_worktree(p));
    }
    #[test]
    fn failures() {
        let d = tempfile::tempdir().unwrap();
        assert!(validate(d.path()).is_err());
        assert!(validate(&d.path().join("nope")).is_err());
        assert!(buildroot("/x", "").is_err());
    }
}

/// Environment variable that makes a `gbs-rs build --worktree` child build
/// only the target with this index.
pub const CHILD_TARGET_ENV: &str = "GBS_RS_WORKTREE_TARGET";

/// The target a child of a parallel worktree build is responsible for.
#[must_use]
pub fn child_target() -> Option<usize> {
    std::env::var(CHILD_TARGET_ENV).ok()?.parse().ok()
}

/// `GBS_WORKTREE_JOBS`: worktree targets built at the same time (default 1).
#[must_use]
pub fn jobs() -> usize {
    std::env::var("GBS_WORKTREE_JOBS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(1)
}

/// Runs `run(0..n)` on up to `jobs` threads, in index order. Unless
/// `keepgoing`, nothing new starts once a run returned non-zero; those are `None`.
pub fn run_pool(
    n: usize,
    jobs: usize,
    keepgoing: bool,
    run: impl Fn(usize) -> i32 + Sync,
) -> Vec<Option<i32>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let out: Mutex<Vec<Option<i32>>> = Mutex::new(vec![None; n]);
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, n.max(1)) {
            s.spawn(|| loop {
                if !keepgoing && failed.load(Ordering::SeqCst) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= n {
                    break;
                }
                let st = run(i);
                if st != 0 {
                    failed.store(true, Ordering::SeqCst);
                }
                if let Ok(mut o) = out.lock() {
                    o[i] = Some(st);
                }
            });
        }
    });
    out.into_inner().unwrap_or_default()
}

#[cfg(test)]
mod pool_tests {
    use super::run_pool;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn targets_run_concurrently_up_to_the_job_count() {
        let (active, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let r = run_pool(5, 2, false, |_| {
            let n = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            active.fetch_sub(1, Ordering::SeqCst);
            0
        });
        assert_eq!(r, vec![Some(0); 5]);
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failure_stops_new_targets_unless_keepgoing() {
        let r = run_pool(4, 1, false, |i| i32::from(i == 1));
        assert_eq!(r, [Some(0), Some(1), None, None]);
        let r = run_pool(4, 1, true, |i| i32::from(i == 1));
        assert_eq!(r, [Some(0), Some(1), Some(0), Some(0)]);
    }
}
