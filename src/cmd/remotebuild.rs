//! `gbs remotebuild`
use super::export::{export_sources, ExportJob, ExportOpts};
use super::obs::{Api, ObsHttp, Transport};
use crate::cli::RemotebuildArgs;
use crate::conf::{Config, Section};
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::util;
use crate::{log, spec};
use std::path::PathBuf;

fn target_project(args: &RemotebuildArgs, obs: &Section, user: &str, base: Option<&str>) -> String {
    if let Some(t) = &args.target_obsprj {
        return t.clone();
    }
    if let Some(t) = obs.target.as_ref().filter(|t| !t.is_empty()) {
        return t.clone();
    }
    match base {
        Some(b) => format!("home:{user}:gbs:{b}"),
        None => format!("home:{user}:gbs"),
    }
}

fn show_buildlog<T: Transport>(
    api: &Api<T>,
    prj: &str,
    pkg: &str,
    repo: &str,
    arch: &str,
) -> Result<()> {
    let status = api.results(prj, pkg)?;
    let Some(state) = status.get(repo).and_then(|a| a.get(arch)) else {
        let valid: Vec<String> = status
            .iter()
            .flat_map(|(r, a)| a.keys().map(move |k| format!("{r:<15}{k:<15}")))
            .collect();
        return gbs(format!("no valid repo / arch specified for buildlog, valid arguments of repo and arch are:\n{}", valid.join("\n")));
    };
    if !["failed", "succeeded", "building", "finishing"].contains(&state.as_str()) {
        return gbs(format!(
            "build status of {pkg} for {repo}/{arch} is {state}, no build log."
        ));
    }
    log::info(&format!("build log for {prj}/{pkg}/{repo}/{arch}"));
    println!("{}", api.buildlog(prj, pkg, repo, arch)?);
    Ok(())
}

fn show_status<T: Transport>(api: &Api<T>, prj: &str, pkg: &str) -> Result<()> {
    let status = api.results(prj, pkg)?;
    let lines: Vec<String> = status
        .iter()
        .flat_map(|(r, a)| a.iter().map(move |(k, s)| format!("{r:<15}{k:<15}{s:<15}")))
        .collect();
    if lines.is_empty() {
        log::info("no build results from build server");
    } else {
        log::info(&format!(
            "build results from build server:\n{}",
            lines.join("\n")
        ));
    }
    Ok(())
}

/// Creates or updates the package on the server from the exported files.
/// Returns false when there was nothing to do.
fn submit<T: Transport>(
    api: &Api<T>,
    prj: &str,
    base: Option<&str>,
    pkg: &str,
    files: &[PathBuf],
    message: &str,
    arch: Option<&str>,
) -> Result<bool> {
    log::info(&format!("checking status of obs project: {prj} ..."));
    let mut has_repos = false;
    if !api.exists(prj, None)? {
        log::info(&format!("creating new project {prj}"));
        api.create_project(prj, base)?;
    } else {
        has_repos = !api.repos(prj)?.is_empty();
        if !has_repos {
            log::warning(&format!("no available build repos for {prj}"));
        }
    }
    let upload = if api.exists(prj, Some(pkg))? {
        api.changed(prj, pkg, files)?
    } else {
        log::info(&format!("creating new package {prj}/{pkg}"));
        api.create_package(prj, pkg)?;
        files.to_vec()
    };
    if upload.is_empty() {
        if !has_repos {
            log::warning(
                "no local changes found. can't trigger rebuild as no available build repos found",
            );
            return Ok(false);
        }
        log::warning("no local changes found. Triggering rebuild");
        api.rebuild(prj, pkg, arch)?;
    } else {
        log::info("commit packaging files to build server ...");
        api.commit(prj, pkg, files, &upload, message).map_err(|e| {
            Error::Gbs(format!(
                "commit packages fail: {e}, please check the permission of target project:{prj}"
            ))
        })?;
        log::info("local changes submitted to build server successfully");
    }
    Ok(true)
}

/// `gbs remotebuild` entry point.
///
/// # Errors
/// Fails on configuration, export or OBS errors.
pub fn main(conf: &mut Config, args: RemotebuildArgs, debug: bool) -> Result<()> {
    let profile = conf.profile(args.profile.as_deref())?;
    let Some(obs) = profile.obs else {
        return gbs("no obs api found, please add it to gbs conf and try again");
    };
    let Some(user) = obs.url.user.clone() else {
        return gbs("empty user is not allowed for remotebuild, please add user/passwd to gbs conf, and try again");
    };
    if args.commit.is_some() && args.include_all {
        return Err(Error::Usage(
            "--commit can't be specified together with --include-all".into(),
        ));
    }
    if args.buildlog && (args.repository.is_none() || args.arch.is_none()) {
        return gbs("please specify arch(-A) and repository(-R)");
    }
    let repo = Repo::open(&args.gitdir)?;
    conf.read_local(&repo.path)?;
    if !(args.buildlog || args.status) {
        util::git_status_checker(&repo, args.commit.as_deref(), args.include_all)?;
    }
    let pkgdir = conf.packaging_dir(&args.packaging_dir)?;
    let commit = match &args.commit {
        Some(c) => c.clone(),
        None if args.include_all => "WC.UNTRACKED".into(),
        None => "HEAD".into(),
    };
    let (spec_path, _) = util::guess_spec(&repo.path, &pkgdir, args.spec.as_deref(), &commit)?;
    let package = if args.include_all {
        spec::parse_file(&repo.path.join(&spec_path))?.name
    } else {
        let text = util::show_file_from_rev(&repo.path, &spec_path, &commit).ok_or_else(|| {
            Error::Gbs(format!(
                "failed to checkout {spec_path} from commit: {commit}"
            ))
        })?;
        spec::parse(&text).name
    };
    if package.is_empty() {
        return gbs("can't get correct name.");
    }
    let base = args
        .base_obsprj
        .clone()
        .or(obs.base.clone())
        .filter(|b| !b.is_empty());
    let target = target_project(&args, &obs, &user, base.as_deref());
    let work = util::temp_dir(conf.tmpdir(), ".gbs_remotebuild_")?;
    let export_dir = work.path().join("export");
    std::fs::create_dir(&export_dir)?;
    let apiurl = obs.url.to_string();
    let osc = ObsHttp {
        base: obs.url.as_str().to_string(),
        userpwd: format!("{user}:{}", obs.url.passwd.as_deref().unwrap_or("")),
    };
    let api = Api {
        t: &osc,
        user: &user,
    };
    if args.buildlog {
        return show_buildlog(
            &api,
            &target,
            &package,
            args.repository.as_deref().unwrap_or(""),
            args.arch.as_deref().unwrap_or(""),
        );
    }
    if args.status {
        return show_status(&api, &target, &package);
    }
    let opts = ExportOpts {
        upstream_branch: args.upstream_branch.clone(),
        upstream_tag: args.upstream_tag.clone(),
        squash_patches_until: args.squash_patches_until.clone(),
        packaging_dir: args.packaging_dir.clone(),
        fallback_to_native: args.fallback_to_native,
        no_patch_export: args.no_patch_export,
        debug,
        ..ExportOpts::default()
    };
    export_sources(
        conf,
        &repo,
        &opts,
        &ExportJob {
            commit: &commit,
            export_dir: &export_dir,
            spec: &spec_path,
            create_tarball: true,
        },
    )?;
    let message = repo.out(&[
        "log",
        "-1",
        "--format=%s",
        args.commit.as_deref().unwrap_or("HEAD"),
    ])?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&export_dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    files.sort();
    if submit(
        &api,
        &target,
        base.as_deref(),
        &package,
        &files,
        message.trim(),
        args.arch.as_deref(),
    )? {
        log::info(&format!("follow the link to monitor the build progress:\n{}/package/show?package={package}&project={target}", apiurl.replace("api", "build")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::obs::tests::Fake;
    fn fake(replies: Vec<(&'static str, Option<&'static str>)>) -> Fake {
        Fake {
            calls: Default::default(),
            replies,
        }
    }
    #[test]
    fn unchanged_package_triggers_rebuild() {
        let f = fake(vec![
            (
                "GET /source/p/_meta",
                Some("<project><repository name='s'/></project>"),
            ),
            ("GET /source/p/k?expand=1", Some("<directory/>")),
        ]);
        assert!(submit(&Api { t: &f, user: "u" }, "p", None, "k", &[], "m", None).unwrap());
        assert!(f.calls.borrow().iter().any(|c| c.contains("cmd=rebuild")));
    }
    #[test]
    fn unchanged_package_without_repos_does_nothing() {
        let f = fake(vec![
            ("GET /source/p/_meta", Some("<project/>")),
            ("GET /source/p/k?expand=1", Some("<directory/>")),
        ]);
        assert!(!submit(&Api { t: &f, user: "u" }, "p", None, "k", &[], "m", None).unwrap());
    }
    #[test]
    fn new_package_is_created_and_committed() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a.spec");
        std::fs::write(&file, "x").unwrap();
        let f = fake(vec![
            ("GET /source/p/_meta", None),
            ("GET /source/p/k/_meta", None),
        ]);
        assert!(submit(
            &Api { t: &f, user: "u" },
            "p",
            None,
            "k",
            &[file],
            "m",
            None
        )
        .unwrap());
        let calls = f.calls.borrow().join("\n");
        assert!(calls.contains("PUT /source/p/k/_meta") && calls.contains("commitfilelist"));
    }
    #[test]
    fn status_and_buildlog_states() {
        let r = "<resultlist><result repository='s' arch='a'><status code='blocked'/></result></resultlist>";
        let f = fake(vec![("GET /build/p/_result", Some(r))]);
        let api = Api { t: &f, user: "u" };
        assert!(show_status(&api, "p", "k").is_ok());
        assert!(show_buildlog(&api, "p", "k", "s", "a").is_err());
        assert!(show_buildlog(&api, "p", "k", "nope", "a").is_err());
    }
}
