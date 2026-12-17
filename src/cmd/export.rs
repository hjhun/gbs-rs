//! `gbs export`, and the export step shared with `remotebuild`.
use crate::cli::ExportArgs;
use crate::conf::{is_true, Config};
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::upstream_export::{self, Outcome};
use crate::util::{self, abspath, s};
use crate::{log, native_export, proc};
use std::path::Path;

/// Options that influence how git-buildpackage exports sources.
/// What to export in one git-buildpackage run.
#[derive(Clone, Copy)]
pub struct ExportJob<'a> {
    /// Commit-ish to export (or `WC.UNTRACKED` for the work tree).
    pub commit: &'a str,
    /// Directory receiving the exported files.
    pub export_dir: &'a Path,
    /// Spec file, relative to the repository.
    pub spec: &'a str,
    /// Whether to create the upstream tarball.
    pub create_tarball: bool,
}

#[derive(Default)]
pub struct ExportOpts {
    pub upstream_branch: Option<String>,
    pub upstream_tag: Option<String>,
    pub squash_patches_until: Option<String>,
    pub packaging_dir: Option<String>,
    pub fallback_to_native: bool,
    pub no_patch_export: bool,
    pub source_rpm: bool,
    pub with_submodules: bool,
    pub debug: bool,
}

fn is_native(conf: &Config, repo: &Repo, opts: &ExportOpts) -> Result<bool> {
    if let Some(forced) = conf.opt("general", "native") {
        return Ok(is_true(&forced));
    }
    Ok(!repo.has_branch(&conf.arg_or(&opts.upstream_branch, "upstream_branch")?))
}

/// Decides whether a job is exported in native mode. The flag tells that this
/// is only because the commit shares no history with the upstream branch.
fn native_mode(
    conf: &Config,
    repo: &Repo,
    opts: &ExportOpts,
    job: &ExportJob,
    force_native: bool,
) -> Result<(bool, bool)> {
    if force_native || is_native(conf, repo, opts)? || opts.no_patch_export {
        return Ok((true, false));
    }
    let upstream = conf.arg_or(&opts.upstream_branch, "upstream_branch")?;
    let commitish = if job.commit == "WC.UNTRACKED" {
        "HEAD"
    } else {
        job.commit
    };
    let orphan = repo
        .try_out(&["merge-base", commitish, &upstream])
        .is_none();
    Ok((orphan, orphan))
}

/// Exports a native package without git-buildpackage.
fn export_native(
    conf: &Config,
    repo: &Repo,
    opts: &ExportOpts,
    job: &ExportJob,
    tmp: &Path,
) -> Result<()> {
    let pkgdir = conf.packaging_dir(&opts.packaging_dir)?;
    let reponame = repo.remote_url().map(|u| url_path(&u)).unwrap_or_default();
    native_export::export(&native_export::NativeJob {
        repo,
        commit: job.commit,
        pkgdir: &pkgdir,
        spec: job.spec,
        export_dir: job.export_dir,
        tmp_dir: tmp,
        vcs_tag: &format!("{reponame}#%(commit)s"),
        create_tarball: job.create_tarball,
        level: 6,
    })
}

/// Exports a package with an upstream branch without git-buildpackage, when
/// the case is simple enough.
fn export_upstream(
    conf: &Config,
    repo: &Repo,
    opts: &ExportOpts,
    job: &ExportJob,
    tmp: &Path,
) -> Result<Outcome> {
    let squash = conf.arg_or(&opts.squash_patches_until, "squash_patches_until")?;
    if !squash.is_empty() || !conf.orphan_packaging().is_empty() {
        return Ok(Outcome::Unsupported("squash or orphan packaging".into()));
    }
    let pkgdir = conf.packaging_dir(&opts.packaging_dir)?;
    let reponame = repo.remote_url().map(|u| url_path(&u)).unwrap_or_default();
    let tag = util::to_gbp_format(&conf.arg_or(&opts.upstream_tag, "upstream_tag")?);
    let exclude = format!("({pkgdir}/.*|.gbs.conf)");
    upstream_export::export(
        &native_export::NativeJob {
            repo,
            commit: job.commit,
            pkgdir: &pkgdir,
            spec: job.spec,
            export_dir: job.export_dir,
            tmp_dir: tmp,
            vcs_tag: &format!("{reponame}#%(commit)s"),
            create_tarball: job.create_tarball,
            level: 6,
        },
        &upstream_export::Upstream {
            tag_format: &tag,
            exclude: &exclude,
            compress: 102_400,
        },
    )
}

/// Builds the argument list for `git-buildpackage-rpm`.
pub fn gbp_args(
    conf: &Config,
    repo: &Repo,
    opts: &ExportOpts,
    job: &ExportJob,
    tmp_dir: &Path,
    force_native: bool,
) -> Result<Vec<String>> {
    let ExportJob {
        commit,
        export_dir,
        spec,
        create_tarball,
    } = *job;
    let upstream_branch = conf.arg_or(&opts.upstream_branch, "upstream_branch")?;
    let upstream_tag = util::to_gbp_format(&conf.arg_or(&opts.upstream_tag, "upstream_tag")?);
    let squash = conf.arg_or(&opts.squash_patches_until, "squash_patches_until")?;
    let reponame = repo.remote_url().map(|u| url_path(&u)).unwrap_or_default();
    let pkgdir = conf.packaging_dir(&opts.packaging_dir)?;
    let mut argv = vec![
        "git-buildpackage-rpm".to_string(),
        "--git-color-scheme=magenta:green:yellow:red".into(),
        "--git-notify=off".into(),
        "--git-ignore-new".into(),
        "--git-compression-level=6".into(),
        format!("--git-export-dir={}", export_dir.display()),
        format!("--git-tmp-dir={}", tmp_dir.display()),
        format!("--git-packaging-dir={pkgdir}"),
        format!("--git-spec-file={spec}"),
        "--git-pq-branch=development/%(branch)s/%(upstreamversion)s".into(),
        format!("--git-upstream-branch={upstream_branch}"),
        format!("--git-upstream-tag={upstream_tag}"),
        format!("--git-spec-vcs-tag={reponame}#%(commit)s"),
        if create_tarball {
            "--git-force-create"
        } else {
            "--git-no-create-orig"
        }
        .into(),
    ];
    if opts.debug {
        argv.push("--git-verbose".into());
    }
    let mut export_rev = commit.to_string();
    if force_native || is_native(conf, repo, opts)? || opts.no_patch_export {
        argv.push("--git-native=on".into());
    } else {
        let commitish = if commit == "WC.UNTRACKED" {
            "HEAD"
        } else {
            commit
        };
        if repo
            .try_out(&["merge-base", commitish, &upstream_branch])
            .is_none()
        {
            log::warning("No common ancestor between export commit and upstream, enable native packaging mode");
            argv.push("--git-native=on".into());
        } else {
            argv.extend([
                "--git-native=off".to_string(),
                "--git-patch-export".into(),
                "--git-patch-export-compress=100k".into(),
                format!("--git-patch-export-squash-until={squash}"),
                format!("--git-patch-export-ignore-path=^({pkgdir}/.*|.gbs.conf)"),
            ]);
            let orphan = conf.orphan_packaging();
            if !orphan.is_empty() {
                export_rev = orphan;
                argv.push(format!("--git-patch-export-rev={commit}"));
            }
            if repo.has_branch("pristine-tar") {
                argv.push("--git-pristine-tar".into());
            }
        }
    }
    argv.push(format!("--git-export={export_rev}"));
    if opts.source_rpm {
        argv.extend(proc::argv(&[
            "--git-builder=rpmbuild",
            "--git-rpmbuild-builddir=.",
            "--git-rpmbuild-builddir=.",
            "--git-rpmbuild-rpmdir=.",
            "--git-rpmbuild-sourcedir=.",
            "--git-rpmbuild-specdir=.",
            "--git-rpmbuild-srpmdir=.",
            "--git-rpmbuild-buildrootdir=.",
            "--short-circuit",
            "-bs",
        ]));
    } else {
        argv.extend(proc::argv(&["--git-builder=osc", "--git-no-build"]));
    }
    if opts.with_submodules {
        argv.push("--git-submodules".into());
    }
    Ok(argv)
}

/// Path component of a git remote URL, without leading slashes (like `urlparse`).
fn url_path(url: &str) -> String {
    let path = match url.find("://") {
        Some(i) => url[i + 3..].find('/').map_or("", |j| &url[i + 3 + j..]),
        // scp-like "host:path": urlparse treats a valid scheme-looking host as the scheme
        None => match url.split_once(':') {
            Some((scheme, rest))
                if !scheme.is_empty()
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                    && scheme.starts_with(|c: char| c.is_ascii_alphabetic()) =>
            {
                rest
            }
            _ => url,
        },
    };
    path.trim_start_matches('/').to_string()
}

/// Exports packaging files of `commit` into `export_dir`.
///
/// # Errors
/// Fails if git-buildpackage fails (after the native fallback, when enabled).
pub fn export_sources(
    conf: &Config,
    repo: &Repo,
    opts: &ExportOpts,
    job: &ExportJob,
) -> Result<()> {
    let tmp = util::temp_dir(conf.tmpdir(), "gbp_")?;
    let run = |native| -> Result<i32> {
        let (is_native_job, orphan) = native_mode(conf, repo, opts, job, native)?;
        let internal = std::env::var("GBS_GBP").map_or(true, |v| v != "external");
        let plain =
            internal && !opts.with_submodules && !opts.source_rpm && !job.commit.starts_with("WC");
        if plain && !is_native_job {
            match export_upstream(conf, repo, opts, job, tmp.path())? {
                Outcome::Done => return Ok(0),
                Outcome::Failed(msg) => {
                    log::error(&msg);
                    return Ok(2);
                }
                Outcome::Unsupported(why) => {
                    log::debug(&format!("exporting with git-buildpackage: {why}"));
                }
            }
        }
        if plain && is_native_job {
            if orphan {
                log::warning("No common ancestor between export commit and upstream, enable native packaging mode");
            }
            return match export_native(conf, repo, opts, job, tmp.path()) {
                Ok(()) => Ok(0),
                Err(e) => {
                    log::error(&e.to_string());
                    Ok(1)
                }
            };
        }
        let argv = gbp_args(conf, repo, opts, job, tmp.path(), native)?;
        proc::run(&argv, Some(&repo.path))
    };
    let mut ret = run(false)?;
    if ret == 2 && !is_native(conf, repo, opts)? {
        let msg = "Generating upstream tarball and/or generating patches failed. GBS tried this as you have upstream branch in you git tree. Fix the problem by either:\n  1. Update your upstream branch and/or fix the spec file. Also, check the upstream tag format.\n  2. Remove or rename the upstream branch (change the package to native)\nSee https://docs.tizen.org/platform/reference/gbs/gbs-maintenance-models/#manage-upstream-sources for more details.";
        let fallback =
            opts.fallback_to_native || is_true(&conf.get("general", "fallback_to_native")?);
        if fallback {
            log::warning(msg);
            log::info("Falling back to native, i.e. creating source archive directly from exported commit, without any patches.");
            ret = run(true)?;
        } else {
            log::error(msg);
        }
    }
    if ret != 0 {
        return gbs("Failed to export packaging files from git tree");
    }
    Ok(())
}

/// Local tracking branches created for the export; deleted again on drop.
struct TrackedBranches<'a> {
    repo: &'a Repo,
    names: Vec<String>,
}

impl<'a> TrackedBranches<'a> {
    fn create(repo: &'a Repo, upstream: &str) -> Result<Self> {
        let remote = repo.remote_branches();
        let mut t = TrackedBranches {
            repo,
            names: Vec::new(),
        };
        for b in [upstream, "pristine-tar"] {
            let found = remote
                .iter()
                .rev()
                .find(|r| r.split_once('/').is_some_and(|(_, n)| n == b));
            if let Some(r) = found.filter(|_| !repo.has_branch(b)) {
                log::info(&format!("tracking branch: {r} -> {b}"));
                repo.out(&["branch", b, r])?;
                t.names.push(b.to_string());
            }
        }
        Ok(t)
    }
}

impl Drop for TrackedBranches<'_> {
    fn drop(&mut self) {
        for b in &self.names {
            if let Err(e) = self.repo.out(&["branch", "-D", b]) {
                log::warning(&e.to_string());
            }
        }
    }
}

/// Moves a directory, copying when source and destination are on different filesystems.
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let code = proc::run(
        &[String::from("cp"), "-a".into(), "--".into(), s(from), s(to)],
        None,
    )?;
    if code != 0 {
        return gbs(format!(
            "failed to move {} to {}",
            from.display(),
            to.display()
        ));
    }
    Ok(std::fs::remove_dir_all(from)?)
}

/// `gbs export` entry point.
///
/// # Errors
/// Fails on git, git-buildpackage or filesystem errors.
pub fn main(conf: &mut Config, args: ExportArgs, debug: bool) -> Result<()> {
    if args.commit.is_some() && args.include_all {
        return Err(Error::Usage(
            "--commit can't be specified together with --include-all".into(),
        ));
    }
    let repo = Repo::open(&args.gitdir)?;
    conf.read_local(&repo.path)?;
    util::git_status_checker(&repo, args.commit.as_deref(), args.include_all)?;
    let commit = match &args.commit {
        Some(c) => c.clone(),
        None if args.include_all => "WC.UNTRACKED".into(),
        None => "HEAD".into(),
    };
    let orphan = conf.orphan_packaging();
    let spec_commit = if orphan.is_empty() { &commit } else { &orphan };
    let opts = ExportOpts {
        upstream_branch: args.upstream_branch,
        upstream_tag: args.upstream_tag,
        squash_patches_until: args.squash_patches_until,
        packaging_dir: args.packaging_dir,
        fallback_to_native: args.fallback_to_native,
        no_patch_export: args.no_patch_export,
        source_rpm: args.source_rpm,
        with_submodules: args.with_submodules,
        debug,
    };
    let pkgdir = conf.packaging_dir(&opts.packaging_dir)?;
    let (main_spec, rest) =
        util::guess_spec(&repo.path, &pkgdir, args.spec.as_deref(), spec_commit)?;
    let mut outdir = abspath(args.outdir.map_or(repo.path.join(&pkgdir), Into::into));
    std::fs::create_dir_all(&outdir)
        .map_err(|e| Error::Gbs(format!("failed to create {}: {e}", outdir.display())))?;
    let work = util::temp_dir(conf.tmpdir(), ".gbs_export_")?;
    let export_dir = work.path();
    let file_name = |p: &str| {
        Path::new(p)
            .file_name()
            .map(|f| f.to_os_string())
            .unwrap_or_default()
    };
    {
        let _tracked = TrackedBranches::create(
            &repo,
            &conf.arg_or(&opts.upstream_branch, "upstream_branch")?,
        )?;
        export_sources(
            conf,
            &repo,
            &opts,
            &ExportJob {
                commit: &commit,
                export_dir,
                spec: &main_spec,
                create_tarball: true,
            },
        )?;
        if !rest.is_empty() {
            // Each gbp run rewrites the export dir, so keep the updated specs aside.
            let keep = util::temp_dir(conf.tmpdir(), ".gbs_export_")?;
            std::fs::copy(
                export_dir.join(file_name(&main_spec)),
                keep.path().join(file_name(&main_spec)),
            )?;
            for spec in &rest {
                export_sources(
                    conf,
                    &repo,
                    &opts,
                    &ExportJob {
                        commit: &commit,
                        export_dir,
                        spec,
                        create_tarball: false,
                    },
                )?;
                std::fs::copy(
                    export_dir.join(file_name(spec)),
                    keep.path().join(file_name(spec)),
                )?;
            }
            for e in std::fs::read_dir(keep.path())? {
                let e = e?;
                std::fs::copy(e.path(), export_dir.join(e.file_name()))?;
            }
        }
    }
    let spec = crate::spec::parse_file(&export_dir.join(file_name(&main_spec)))?;
    if spec.version.is_empty() {
        return gbs("can't get correct name or version from spec file.");
    }
    if !args.outdir_directly {
        outdir = outdir.join(format!("{}-{}-{}", spec.name, spec.version, spec.release));
    }
    if outdir.exists() {
        let _ = std::fs::remove_dir_all(&outdir);
    }
    move_dir(export_dir, &outdir)?;
    if opts.source_rpm {
        let base = outdir.file_name().map(s).unwrap_or_default();
        log::info(&format!(
            "source rpm generated to:\n     {}/{base}.src.rpm",
            outdir.display()
        ));
    }
    log::info(&format!(
        "package files have been exported to:\n     {}",
        outdir.display()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::url_path;
    #[test]
    fn remote_url_paths() {
        assert_eq!(
            url_path("ssh://me@review.tizen.org:29418/tools/gbs"),
            "tools/gbs"
        );
        assert_eq!(url_path("/srv/git/x.git"), "srv/git/x.git");
        assert_eq!(url_path("me@host:tools/gbs"), "me@host:tools/gbs");
        assert_eq!(url_path("https://host"), "");
    }
}
