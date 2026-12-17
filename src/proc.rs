//! Helpers for running external tools without a shell.
use crate::error::{Error, Result};
use std::path::Path;
use std::process::Command;
use std::sync::{atomic::AtomicBool, Arc};

/// Runs `argv` with inherited stdio and returns its exit code (128 if killed by a signal).
///
/// SIGINT is caught in this process while the child runs, so Ctrl-C is handled
/// by the child and gbs waits for it to finish cleaning up (as `system(3)` does).
///
/// # Errors
/// Returns an error if the program cannot be started.
pub fn run(argv: &[String], cwd: Option<&Path>) -> Result<i32> {
    let (prog, rest) = argv
        .split_first()
        .ok_or(Error::Gbs("empty command".into()))?;
    let mut cmd = Command::new(prog);
    cmd.args(rest);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let guard = signal_hook::flag::register(
        signal_hook::consts::SIGINT,
        Arc::new(AtomicBool::new(false)),
    );
    let status = cmd.status();
    if let Ok(id) = guard {
        signal_hook::low_level::unregister(id);
    }
    let status = status.map_err(|e| Error::Gbs(format!("failed to run {prog}: {e}")))?;
    Ok(status.code().unwrap_or(128))
}

/// Builds an owned argv from string slices.
pub fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}
