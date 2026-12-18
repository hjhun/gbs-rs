//! `gbs import`
use crate::cli::ImportArgs;
use crate::conf::Config;
use crate::error::{gbs, Result};
use crate::rpm_import::{self, Outcome};
use crate::util::{self, abspath, s};
use crate::{log, proc};
use std::path::Path;

fn gbp_args(
    conf: &Config,
    args: &ImportArgs,
    path: &str,
    tmp: &Path,
    debug: bool,
    pristine_tar: bool,
) -> Result<Vec<String>> {
    let srpm = path.ends_with(".src.rpm") || path.ends_with(".spec");
    let mut p = vec![
        if srpm {
            "git-import-srpm"
        } else {
            "git-import-orig-rpm"
        }
        .to_string(),
        "--color-scheme=magenta:green:yellow:red".into(),
        format!(
            "--packaging-dir={}",
            conf.packaging_dir(&args.packaging_dir)?
        ),
        format!(
            "--upstream-branch={}",
            conf.arg_or(&args.upstream_branch, "upstream_branch")?
        ),
        path.to_string(),
        format!(
            "--upstream-tag={}",
            util::to_gbp_format(&conf.arg_or(&args.upstream_tag, "upstream_tag")?)
        ),
        format!("--tmp-dir={}", tmp.display()),
    ];
    if debug {
        p.push("--verbose".into());
    }
    if !args.no_pristine_tar && pristine_tar {
        p.push("--pristine-tar".into());
    }
    p.extend(args.filter.iter().map(|f| format!("--filter={f}")));
    if let Some(t) = &args.upstream_vcs_tag {
        p.push(format!("--upstream-vcs-tag={t}"));
    }
    if srpm {
        p.push("--create-missing-branches".into());
        for (on, flag) in [
            (args.allow_same_version, "--allow-same-version"),
            (args.native, "--native"),
            (args.orphan_packaging, "--orphan-packaging"),
            (args.no_patch_import, "--no-patch-import"),
        ] {
            if on {
                p.push(flag.into());
            }
        }
    } else {
        p.push(if args.merge { "--merge" } else { "--no-merge" }.into());
    }
    Ok(p)
}

fn import_one(conf: &Config, args: &ImportArgs, path: &str, debug: bool) -> Result<()> {
    let tmp = util::temp_dir(conf.tmpdir(), "gbp_")?;
    let argv = gbp_args(
        conf,
        args,
        path,
        tmp.path(),
        debug,
        Path::new("/usr/bin/pristine-tar").exists(),
    )?;
    let srpm = argv[0] == "git-import-srpm";
    if srpm
        && path.ends_with(".src.rpm")
        && std::env::var("GBS_GBP").map_or(true, |v| v != "external")
    {
        let opts = rpm_import::Options {
            srpm: path.into(),
            packaging_dir: conf.packaging_dir(&args.packaging_dir)?,
            upstream_branch: conf.arg_or(&args.upstream_branch, "upstream_branch")?,
            upstream_tag: util::to_gbp_format(&conf.arg_or(&args.upstream_tag, "upstream_tag")?),
            tmp_dir: tmp.path().into(),
            filters: args.filter.clone(),
            pristine_tar: !args.no_pristine_tar && Path::new("/usr/bin/pristine-tar").exists(),
            vcs_tag: args.upstream_vcs_tag.clone(),
            allow_same_version: args.allow_same_version,
            native: args.native,
            orphan_packaging: args.orphan_packaging,
            patch_import: !args.no_patch_import,
        };
        match rpm_import::run_import(&opts) {
            Ok(Outcome::Done) => return Ok(()),
            Ok(Outcome::PatchesFailed) => {
                log::warning("Importing of patches into packaging branch failed! Please import manually (apply and commit to git, remove files from packaging dir and spec) in order to enable automatic patch generation.");
                return Ok(());
            }
            Ok(Outcome::Unsupported(why)) => {
                log::debug(&format!("git-import-srpm fallback: {why}"))
            }
            Err(e) => {
                log::error(&e.to_string());
                return gbs(format!("Failed to import {path}"));
            }
        }
    }
    match proc::run(&argv, None)? {
        0 => Ok(()),
        2 if srpm => {
            log::warning("Importing of patches into packaging branch failed! Please import manually (apply and commit to git, remove files from packaging dir and spec) in order to enable automatic patch generation.");
            Ok(())
        }
        _ => gbs(format!("Failed to import {path}")),
    }
}

fn import_list<'a>(
    conf: &Config,
    args: &ImportArgs,
    paths: impl Iterator<Item = &'a str>,
    debug: bool,
) -> Result<()> {
    let mut failed = false;
    for p in paths {
        if let Err(e) = import_one(conf, args, p, debug) {
            log::error(&e.to_string());
            failed = true;
        }
    }
    if failed {
        gbs("Failed to import some packages")
    } else {
        Ok(())
    }
}

/// `gbs import` entry point.
///
/// # Errors
/// Fails if nothing was specified or git-buildpackage fails.
pub fn main(conf: &Config, args: ImportArgs, debug: bool) -> Result<()> {
    // git-buildpackage inherits our environment; set_var would need no unsafe
    // on edition 2021.
    if let Some(n) = &args.author_name {
        std::env::set_var("GIT_AUTHOR_NAME", n);
    }
    if let Some(e) = &args.author_email {
        std::env::set_var("GIT_AUTHOR_EMAIL", e);
    }
    let mut specified = false;
    if let Some(p) = &args.path {
        import_one(conf, &args, &s(abspath(p)), debug)?;
        specified = true;
    }
    if let Some(list) = &args.source_package_list {
        import_list(conf, &args, list.split(','), debug)?;
        specified = true;
    }
    if let Some(f) = &args.source_package_from_file {
        if !f.exists() {
            return gbs(format!(
                "specified package list file {} not exists",
                f.display()
            ));
        }
        let text = std::fs::read_to_string(f)?;
        import_list(
            conf,
            &args,
            text.lines().map(str::trim).filter(|l| !l.is_empty()),
            debug,
        )?;
        specified = true;
    }
    if !specified {
        return gbs("No package is imported, please specify package path.");
    }
    log::info("done.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn conf() -> Config {
        Config::from_files(vec![]).unwrap()
    }
    #[test]
    fn srpm_flags() {
        let a = ImportArgs {
            native: true,
            filter: vec!["*.o".into()],
            ..ImportArgs::default()
        };
        let v = gbp_args(&conf(), &a, "/x/a.src.rpm", Path::new("/t"), true, true).unwrap();
        assert_eq!(v[0], "git-import-srpm");
        for f in [
            "--verbose",
            "--pristine-tar",
            "--native",
            "--filter=*.o",
            "--upstream-tag=upstream/%(upstreamversion)s",
        ] {
            assert!(v.contains(&f.to_string()), "{f}");
        }
    }
    #[test]
    fn tarball_flags() {
        let a = ImportArgs {
            merge: true,
            upstream_vcs_tag: Some("v1".into()),
            ..ImportArgs::default()
        };
        let v = gbp_args(&conf(), &a, "/x/a.tar.gz", Path::new("/t"), false, false).unwrap();
        assert_eq!(v[0], "git-import-orig-rpm");
        assert_eq!(v.last().unwrap(), "--merge");
    }
    #[test]
    fn nothing_specified() {
        assert!(main(&conf(), ImportArgs::default(), false).is_err());
    }
}
