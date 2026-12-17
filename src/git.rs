//! Thin wrapper over the `git` CLI, replacing `gbp.rpm.git`.
use crate::error::{gbs, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A git work tree opened at its top-level directory.
pub struct Repo {
    /// Absolute path of the work tree root.
    pub path: PathBuf,
}

impl Repo {
    /// Opens `path`, which must be the root of a git work tree.
    ///
    /// # Errors
    /// Fails if `path` is not a repository root (subdirectories are rejected, like gbp).
    pub fn open(path: &Path) -> Result<Repo> {
        let repo = Repo {
            path: path.to_path_buf(),
        };
        match repo.try_out(&["rev-parse", "--show-cdup"]) {
            Some(cdup) if cdup.trim().is_empty() => Ok(repo),
            _ => gbs(format!("No Git repository at '{}'", path.display())),
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.args(args).current_dir(&self.path);
        c
    }

    /// Runs git and returns stdout, or `None` on a non-zero exit.
    pub fn try_out(&self, args: &[&str]) -> Option<String> {
        let out = self.cmd(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Runs git and returns stdout.
    ///
    /// # Errors
    /// Fails with git's stderr on a non-zero exit.
    pub fn out(&self, args: &[&str]) -> Result<String> {
        match self.cmd(args).output() {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => gbs(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(e) => gbs(format!("failed to run git: {e}")),
        }
    }

    /// True if a local branch of this name exists.
    pub fn has_branch(&self, name: &str) -> bool {
        self.try_out(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ])
        .is_some()
    }

    /// Name of the checked out branch.
    ///
    /// # Errors
    /// Fails on a detached HEAD.
    pub fn branch(&self) -> Result<String> {
        Ok(self
            .out(&["symbolic-ref", "--short", "HEAD"])?
            .trim()
            .to_string())
    }

    /// Remote-tracking branches such as `origin/upstream`.
    pub fn remote_branches(&self) -> Vec<String> {
        self.try_out(&["for-each-ref", "--format=%(refname:short)", "refs/remotes"])
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// URL of the remote that the current branch uses, if any remote exists.
    pub fn remote_url(&self) -> Option<String> {
        let remotes: Vec<String> = self
            .try_out(&["remote"])?
            .lines()
            .map(str::to_string)
            .collect();
        let mut name = if remotes.iter().any(|r| r == "origin") {
            "origin".to_string()
        } else {
            remotes.first()?.clone()
        };
        if let Ok(b) = self.branch() {
            if let Some(cfg) = self.try_out(&["config", &format!("branch.{b}.remote")]) {
                let cfg = cfg.trim();
                if remotes.iter().any(|r| r == cfg) {
                    name = cfg.to_string();
                } else if cfg != "." {
                    crate::log::warning(&format!("You appear to have non-existent remote '{cfg}' configured for branch '{b}'. Check your git config!"));
                }
            }
        }
        Some(
            self.try_out(&["remote", "get-url", &name])?
                .trim()
                .to_string(),
        )
    }

    /// Splits `git status` into (untracked, uncommitted) file lists.
    ///
    /// # Errors
    /// Fails if git status fails.
    pub fn status(&self) -> Result<(Vec<String>, Vec<String>)> {
        let raw = self.out(&["status", "--porcelain", "-z"])?;
        let (mut untracked, mut changed) = (Vec::new(), Vec::new());
        let mut it = raw.split('\0').filter(|s| s.len() > 3);
        while let Some(e) = it.next() {
            let (code, name) = (&e[..2], e[3..].to_string());
            if code.starts_with(['R', 'C']) {
                it.next();
            }
            if code == "??" {
                untracked.push(name)
            } else {
                changed.push(name)
            }
        }
        Ok((untracked, changed))
    }
}
