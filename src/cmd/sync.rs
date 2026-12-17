//! `gbs clone` and `gbs pull`
use crate::cli::{CloneArgs, PullArgs};
use crate::conf::Config;
use crate::error::{gbs, Result};
use crate::{log, proc};

/// `gbs clone` entry point.
///
/// # Errors
/// Fails if `gbp-clone` fails.
pub fn clone(conf: &Config, args: CloneArgs, debug: bool) -> Result<()> {
    let mut argv = vec![
        "gbp-clone".to_string(),
        "--color-scheme=magenta:green:yellow:red".into(),
        "--pristine-tar".into(),
        format!(
            "--upstream-branch={}",
            conf.arg_or(&args.upstream_branch, "upstream_branch")?
        ),
        format!(
            "--packaging-branch={}",
            conf.arg_or(&args.packaging_branch, "packaging_branch")?
        ),
    ];
    if args.all {
        argv.push("--all".into());
    }
    if let Some(d) = &args.depth {
        argv.push(format!("--depth={d}"));
    }
    if debug {
        argv.push("--verbose".into());
    }
    argv.push(args.uri.clone());
    argv.extend(args.directory);
    log::info(&format!("cloning {}", args.uri));
    if proc::run(&argv, None)? != 0 {
        return gbs(format!("Failed to clone {}", args.uri));
    }
    log::info("finished");
    Ok(())
}

/// `gbs pull` entry point.
///
/// # Errors
/// Fails if `gbp-pull` fails.
pub fn pull(conf: &Config, args: PullArgs, debug: bool) -> Result<()> {
    let mut argv = vec![
        "gbp-pull".to_string(),
        "--color-scheme=magenta:green:yellow:red".into(),
        "--pristine-tar".into(),
        format!(
            "--upstream-branch={}",
            conf.arg_or(&args.upstream_branch, "upstream_branch")?
        ),
        "--packaging-branch=master".into(),
    ];
    if let Some(d) = &args.depth {
        argv.push(format!("--depth={d}"));
    }
    for (on, flag) in [
        (args.force, "--force=clean"),
        (args.all, "--all"),
        (debug, "--verbose"),
    ] {
        if on {
            argv.push(flag.into());
        }
    }
    log::info("updating from remote");
    match proc::run(&argv, None)? {
        0 => {
            log::info("finished");
            Ok(())
        }
        2 => gbs("Failed to update some of the branches!"),
        _ => gbs("Update failed!"),
    }
}
