//! Export of packages with an upstream branch: source archive of the upstream
//! tag plus one patch per commit on top of it.
use crate::error::Result;
use crate::native_export::{extract_packaging, io, make_archive, set_vcs_tag, NativeJob};
use crate::{log, patchgen, spec, spec_edit};

/// Result of an export attempt.
pub enum Outcome {
    /// Everything was written.
    Done,
    /// Not handled here; the caller should use git-buildpackage.
    Unsupported(String),
    /// The archive or the patches could not be generated (gbp exit code 2).
    Failed(String),
}

/// Extra inputs of an upstream-mode export.
pub struct Upstream<'a> {
    /// Tag format with `%(upstreamversion)s` (gbp syntax).
    pub tag_format: &'a str,
    /// Regex of paths that never go into patches.
    pub exclude: &'a str,
    /// Patches above this size in bytes are gzipped (0 = never).
    pub compress: u64,
}

fn tag_name(format: &str, version: &str) -> Option<String> {
    let tag = format
        .replace("%(upstreamversion)s", version)
        .replace("%(vendor)s", "Upstream");
    (!tag.contains("%(")).then(|| tag.replace('~', "_").replace(':', "%"))
}

/// Exports packaging files, the upstream archive and the patches.
///
/// # Errors
/// Fails on I/O errors and when git or the compressor fail.
pub fn export(job: &NativeJob, up: &Upstream) -> Result<Outcome> {
    if job.commit.starts_with("WC") {
        return Ok(Outcome::Unsupported("work tree export".into()));
    }
    if !job.create_tarball {
        return Ok(Outcome::Unsupported("no source archive requested".into()));
    }
    let repo = job.repo;
    let sha = repo.out(&[
        "rev-parse",
        "--verify",
        &format!("{}^{{commit}}", job.commit),
    ])?;
    let sha = sha.trim();
    let spec_text = repo.out(&["show", &format!("{sha}:{}", job.spec)])?;
    if let Some(why) = spec_edit::unsupported(&spec_text) {
        return Ok(Outcome::Unsupported(why));
    }
    let parsed = spec::parse(&spec_text);
    let archive = parsed
        .source
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    if parsed.name.is_empty() || parsed.version.is_empty() || archive.is_empty() {
        return Ok(Outcome::Unsupported("incomplete spec header".into()));
    }
    let Some(tag) = tag_name(up.tag_format, &parsed.version) else {
        return Ok(Outcome::Unsupported("tag format uses other fields".into()));
    };
    if repo
        .try_out(&["rev-parse", "--verify", "-q", &format!("{tag}^{{commit}}")])
        .is_none()
    {
        return Ok(Outcome::Failed(format!(
            "Couldn't find upstream version {}",
            parsed.version
        )));
    }
    if repo.has_branch("pristine-tar") {
        return Ok(Outcome::Unsupported("pristine-tar".into()));
    }
    let infos = match patchgen::plan(repo, &tag, sha)? {
        Ok(infos) => infos,
        Err(why) => return Ok(Outcome::Unsupported(why)),
    };
    extract_packaging(job, sha)?;
    log::info(&format!("{archive} does not exist, creating from '{tag}'"));
    make_archive(
        job,
        &tag,
        &format!("{}-{}/", parsed.name, parsed.version),
        &archive,
    )?;
    log::info(&format!(
        "Generating patches from git ({tag}..{})",
        job.commit
    ));
    let patches = patchgen::write_all(repo, job.export_dir, &infos, up.exclude, up.compress)?;
    let vcs = job.vcs_tag.replace("%(commit)s", sha);
    let text = spec_edit::add_patches(&set_vcs_tag(&spec_text, &vcs), &patches);
    let name = job.spec.rsplit('/').next().unwrap_or(job.spec);
    let path = job.export_dir.join(name);
    std::fs::write(&path, text).map_err(|e| io(&path, &e))?;
    Ok(Outcome::Done)
}
