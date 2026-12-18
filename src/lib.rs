//! Rust port of gbs, the Tizen git build system front end.
//!
//! gbs itself only reads configuration and assembles invocations of other
//! tools (depanneur, git-buildpackage, osc, mic). This crate keeps that split.
#![forbid(unsafe_code)]

pub mod cli;
pub mod cmd;
pub mod conf;
pub mod depanneur;
pub mod error;
pub mod git;
pub mod http;
pub mod log;
pub mod native_export;
pub mod patchgen;
pub mod proc;
pub mod repo;
pub mod rpm_ch;
pub mod rpm_import;
pub mod rpm_patches;
pub mod rpm_store;
pub mod safe_url;
pub mod spec;
pub mod spec_edit;
pub mod speccheck;
pub mod upstream_export;
pub mod util;
pub mod worktree;

/// Parses the process arguments, runs the subcommand and maps errors to an exit code.
pub fn run() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(cmd::build::NATIVE_CHILD) {
        let code = cmd::build::native_child(&args[2..]);
        return std::process::ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    match cli::main() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            log::error(&e.to_string());
            std::process::ExitCode::FAILURE
        }
    }
}
