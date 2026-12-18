//! `gbs changelog`
use crate::cli::ChangelogArgs;
use crate::conf::Config;
use crate::error::{gbs, Result};
use crate::git::Repo;
use crate::rpm_ch::{self, Outcome};
use crate::util;
use crate::{log, proc};

/// `gbs changelog` entry point.
///
/// # Errors
/// Fails if `git-rpm-ch` fails.
pub fn main(conf: &Config, args: ChangelogArgs) -> Result<()> {
    let repo = Repo::open(&args.gitdir)?;
    let pkgdir = conf.packaging_dir(&args.packaging_dir)?;
    let (spec, _) = util::guess_spec(&repo.path, &pkgdir, args.spec.as_deref(), "WC.UNTRACKED")?;
    let mut changes: Vec<String> = std::fs::read_dir(repo.path.join(&pkgdir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| util::s(e.path()))
        .filter(|p| p.ends_with(".changes"))
        .collect();
    changes.sort();
    if changes.len() > 1 {
        log::warning(&format!(
            "Found more than one changes files, {} is taken ",
            changes[0]
        ));
    }
    let file = changes
        .into_iter()
        .next()
        .unwrap_or_else(|| "CHANGES".into());
    if std::env::var("GBS_GBP").map_or(true, |v| v != "external") {
        let opts = rpm_ch::Options {
            repo: repo.path.clone(),
            spec_file: spec.clone(),
            changelog_file: file.clone(),
            editor_cmd: util::editor_cmd(conf),
            since: args.since.clone(),
            all: args.all,
            message: args.message.clone(),
        };
        match rpm_ch::run(&opts) {
            Ok(Outcome::Done) => {
                log::info("Change log has been updated.");
                return Ok(());
            }
            Ok(Outcome::Unsupported(why)) => {
                log::debug(&format!("git-rpm-ch fallback: {why}"));
            }
            Err(e) => {
                log::error(&e.to_string());
                return gbs("Change log has not been updated");
            }
        }
    }
    let mut argv = vec![
        "git-rpm-ch".to_string(),
        "--color-scheme=magenta:green:yellow:red".into(),
        "--ignore-branch".into(),
        "--changelog-revision=%(tagname)s".into(),
        "--spawn-editor=always".into(),
        "--git-author".into(),
        format!("--packaging-dir={pkgdir}"),
        format!("--spec-file={spec}"),
        format!("--changelog-file={file}"),
        format!("--editor-cmd={}", util::editor_cmd(conf)),
    ];
    if let Some(v) = &args.since {
        argv.push(format!("--since={v}"));
    }
    if args.all {
        argv.push("--all".into());
    }
    if let Some(m) = &args.message {
        argv.push(format!("--message={m}"));
    }
    if proc::run(&argv, Some(&repo.path))? != 0 {
        return gbs("Change log has not been updated");
    }
    log::info("Change log has been updated.");
    Ok(())
}
