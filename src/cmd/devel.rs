//! `gbs devel`
use crate::cli::DevelArgs;
use crate::conf::{ini::Ini, Config};
use crate::error::{gbs, Result};
use crate::git::Repo;
use crate::util;
use crate::{log, proc};

fn record_packaging_branch(repo: &Repo, branch: &str) -> Result<()> {
    log::info("Updating local .gbs.conf");
    let path = repo.path.join(".gbs.conf");
    if !path.exists() {
        std::fs::write(&path, "")?;
    }
    let mut ini = Ini::load(&path)?;
    ini.set_in_file("orphan-devel", "packaging_branch", branch, None, None);
    ini.save()?;
    log::info("Committing local .gbs.conf to git");
    repo.out(&["add", ".gbs.conf"])?;
    repo.out(&[
        "commit",
        "-a",
        "-m",
        "Autoupdate local .gbs.conf\n\nGbp-Rpm: Ignore",
    ])?;
    Ok(())
}

/// `gbs devel` entry point.
///
/// # Errors
/// Fails if `gbp-pq-rpm` fails.
pub fn main(conf: &Config, args: DevelArgs, debug: bool) -> Result<()> {
    let repo = Repo::open(&args.gitdir)?;
    let tmp = util::temp_dir(conf.tmpdir(), "gbp_")?;
    let pkgdir = conf.packaging_dir(&args.packaging_dir)?;
    let orphan = conf.orphan_packaging();
    let commit = if orphan.is_empty() {
        "WC.UNTRACKED"
    } else {
        orphan.as_str()
    };
    let (spec, _) = util::guess_spec(&repo.path, &pkgdir, args.spec.as_deref(), commit)?;
    let current = repo.branch().ok();
    let tag = util::to_gbp_format(&conf.arg_or(&args.upstream_tag, "upstream_tag")?);
    let mut argv = vec![
        "gbp-pq-rpm".to_string(),
        "--color-scheme=magenta:green:yellow:red".into(),
        "--vendor=Tizen".into(),
        format!("--tmp-dir={}", tmp.path().display()),
        format!("--packaging-dir={pkgdir}"),
        format!("--new-packaging-dir={pkgdir}"),
        format!("--spec-file={spec}"),
        format!("--upstream-tag={tag}"),
        "--pq-branch=development/%(branch)s/%(upstreamversion)s".into(),
        "--import-files=.gbs.conf".into(),
        "--patch-export-compress=100k".into(),
        format!("--patch-export-ignore-path=^({pkgdir}/.*|.gbs.conf)"),
    ];
    if debug {
        argv.push("--verbose".into());
    }
    if args.retain_history {
        argv.push("--retain-history".into());
    }
    argv.push(if args.action == "start" {
        "import".into()
    } else {
        args.action.clone()
    });
    match args.action.as_str() {
        "export" => log::info("Exporting patches to packaging branch"),
        "convert" => log::info("Converting package to orphan-packaging git layout"),
        _ => {}
    }
    if proc::run(&argv, Some(&repo.path))? != 0 {
        return gbs("Action failed!");
    }
    match (args.action.as_str(), current) {
        ("start", Some(branch)) => record_packaging_branch(&repo, &branch)?,
        ("start", None) => {
            return gbs(
                "started from a detached HEAD: packaging branch was not recorded in .gbs.conf",
            )
        }
        ("convert", _) => {
            log::info("You can now create the development branch with 'gbs devel start'")
        }
        _ => {}
    }
    Ok(())
}
