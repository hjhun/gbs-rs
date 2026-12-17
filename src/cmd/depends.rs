//! `gbs depends`
use super::build;
use crate::cli::DependsArgs;
use crate::conf::Config;
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::util::abspath;
use crate::{log, proc, util};

/// `gbs depends` entry point.
///
/// # Errors
/// Fails if configuration is invalid or depanneur reports a failure.
pub fn main(conf: &mut Config, a: DependsArgs, debug: bool) -> Result<()> {
    if a.commit.is_some() && a.include_all {
        return Err(Error::Usage(
            "--commit can't be specified together with --include-all".into(),
        ));
    }
    let workdir = Repo::open(&a.gitdir).map_or(a.gitdir.clone(), |r| r.path);
    conf.read_local(&workdir)?;
    let arch = build::resolve_arch(a.arch.as_deref())?;
    let profile = conf.profile(a.profile.as_deref())?;
    let root = build::base_buildroot(conf, a.buildroot.as_deref(), &profile)?;
    std::env::set_var("TIZEN_BUILD_ROOT", abspath(root.clone()));
    let repo_opts = build::repo_and_conf_opts(
        conf,
        &profile,
        &arch,
        &a.repositories,
        a.dist.as_deref(),
        false,
    )?;
    if std::env::var("GBS_DEPANNEUR").map_or(true, |v| v != "external")
        && native(conf, &a, debug, &arch, &root, &workdir, &repo_opts)?
    {
        log::info("Done");
        return Ok(());
    }
    let mut cmd = Vec::new();
    if util::hostarch() != arch {
        cmd.extend(build::personality(&arch).map(str::to_string));
    }
    cmd.extend([build::depanneur(), format!("--arch={arch}")]);
    cmd.extend(repo_opts);
    cmd.push(format!("--path={}", workdir.display()));
    if a.tarfile {
        cmd.push("--tarfile".into());
    }
    if a.debug || debug {
        cmd.push("--debug".into());
    }
    cmd.push(format!(
        "--packaging-dir={}",
        conf.packaging_dir(&a.packaging_dir)?
    ));
    cmd.push("--depends".into());
    if a.local_only {
        cmd.push("--depends-local-only".into());
    }
    if !a.style.is_empty() {
        cmd.push(format!("--style={}", a.style));
    }
    if a.include_all {
        cmd.push("--include-all".into());
    }
    if let Some(c) = &a.commit {
        cmd.push(format!("--commit={c}"));
    }
    if proc::run(&cmd, None)? != 0 {
        return gbs("some packages failed to be generate depends files");
    }
    log::info("Done");
    Ok(())
}

/// Runs the in-process port of `depanneur --depends`.
///
/// Returns `false` when the request needs the Perl tool; the caller then
/// runs it.
fn native(
    conf: &Config,
    a: &DependsArgs,
    debug: bool,
    arch: &str,
    root: &str,
    workdir: &std::path::Path,
    repo_opts: &[String],
) -> Result<bool> {
    use crate::depanneur::depends::{run, DependsOptions, Outcome};
    use crate::depanneur::repomd::CurlFetcher;
    let opt = |name: &str| {
        repo_opts
            .iter()
            .find_map(|o| o.strip_prefix(name))
            .map(str::to_string)
    };
    let o = DependsOptions {
        arch: arch.to_string(),
        dist: opt("--dist=").unwrap_or_else(|| "tizen".into()),
        configdir: opt("--configdir="),
        build_root: abspath(root),
        repos: repo_opts
            .iter()
            .filter_map(|o| o.strip_prefix("--repository="))
            .map(str::to_string)
            .collect(),
        path: workdir.display().to_string(),
        packaging_dir: conf.packaging_dir(&a.packaging_dir)?,
        style: if a.style.is_empty() {
            "git".into()
        } else {
            a.style.clone()
        },
        include_all: a.include_all,
        commit: a.commit.clone().unwrap_or_else(|| "HEAD".into()),
        tarfile: a.tarfile,
        exclude: Vec::new(),
        local_only: a.local_only,
        use_higher_deps: false,
    };
    let _ = debug;
    match run(&o, &CurlFetcher) {
        Ok(Outcome::Done) => Ok(true),
        Ok(Outcome::External(why)) => {
            log::info(&format!("using depanneur: {why}"));
            Ok(false)
        }
        Err(e) => {
            log::error(&e);
            gbs("some packages failed to be generate depends files")
        }
    }
}
