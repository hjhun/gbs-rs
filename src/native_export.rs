//! Native-mode source export, the part of `git-buildpackage-rpm --git-export`
//! that gbs uses for packages without an upstream branch.
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::{proc, spec};
use regex::Regex;
use std::path::{Path, PathBuf};

/// What to export.
pub struct NativeJob<'a> {
    /// Repository to export from.
    pub repo: &'a Repo,
    /// Commit-ish to export.
    pub commit: &'a str,
    /// Packaging directory, relative to the repository root.
    pub pkgdir: &'a str,
    /// Spec file path relative to the repository root.
    pub spec: &'a str,
    /// Target directory.
    pub export_dir: &'a Path,
    /// Scratch directory.
    pub tmp_dir: &'a Path,
    /// Value for the `VCS:` tag; `%(commit)s` is replaced by the commit id.
    pub vcs_tag: &'a str,
    /// Whether to create the source archive.
    pub create_tarball: bool,
    /// Compression level of the source archive.
    pub level: u32,
}

pub(crate) fn io(path: &Path, e: &std::io::Error) -> Error {
    Error::Gbs(format!("{}: {e}", path.display()))
}

/// Sets the `VCS:` tag of spec text: an existing tag keeps its layout, a new
/// one is inserted below `Name:` and aligned with it.
pub fn set_vcs_tag(text: &str, value: &str) -> String {
    let existing = Regex::new(r"(?mi)^(VCS:[ \t]*)\S.*$").expect("static regex");
    if existing.is_match(text) {
        return existing
            .replace(text, |c: &regex::Captures| format!("{}{value}", &c[1]))
            .into_owned();
    }
    let name = Regex::new(r"(?mi)^(Name:[ \t]*)\S.*\n").expect("static regex");
    match name.captures(text) {
        Some(c) => {
            let whole = c.get(0).expect("match").as_str();
            let pad = c[1].len().saturating_sub("VCS:".len()).max(1);
            let line = format!("VCS:{}{value}\n", " ".repeat(pad));
            text.replacen(whole, &format!("{whole}{line}"), 1)
        }
        None => text.to_string(),
    }
}

fn compress_cmd(archive: &str, level: u32) -> Option<Vec<String>> {
    let tool = if archive.ends_with(".tar.gz") || archive.ends_with(".tgz") {
        "gzip"
    } else if archive.ends_with(".tar.bz2") || archive.ends_with(".tbz2") {
        "bzip2"
    } else if archive.ends_with(".tar.xz") {
        "xz"
    } else {
        return None;
    };
    Some(proc::argv(&[tool, &format!("-{level}"), "-f"]))
}

/// Creates the source archive of `commit` in the export directory.
pub(crate) fn make_archive(job: &NativeJob, sha: &str, prefix: &str, archive: &str) -> Result<()> {
    let tar = job.tmp_dir.join(format!("{archive}.tar"));
    let prefix = format!("--prefix={prefix}");
    let argv = proc::argv(&[
        "git",
        "archive",
        "--format=tar",
        &prefix,
        "-o",
        &tar.to_string_lossy(),
        sha,
    ]);
    if proc::run(&argv, Some(&job.repo.path))? != 0 {
        return gbs(format!("git archive failed for {sha}"));
    }
    let target: PathBuf = job.export_dir.join(archive);
    let Some(mut cmd) = compress_cmd(archive, job.level) else {
        std::fs::rename(&tar, &target).map_err(|e| io(&target, &e))?;
        return Ok(());
    };
    // Like gbp: the compressor reads a pipe, so no file name or mtime is stored.
    cmd.push("-c".into());
    if cmd[0] == "gzip" {
        cmd.push("-n".into());
    }
    let input = std::fs::File::open(&tar).map_err(|e| io(&tar, &e))?;
    let output = std::fs::File::create(&target).map_err(|e| io(&target, &e))?;
    let status = std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(input)
        .stdout(output)
        .status()
        .map_err(|e| Error::Gbs(format!("failed to run {}: {e}", cmd[0])))?;
    if !status.success() {
        return gbs(format!("{} failed", cmd[0]));
    }
    Ok(())
}

/// Copies the packaging directory of `sha` into the export directory.
pub(crate) fn extract_packaging(job: &NativeJob, sha: &str) -> Result<()> {
    let pk = job.tmp_dir.join("packaging.tar");
    let argv = proc::argv(&[
        "git",
        "archive",
        "--format=tar",
        "-o",
        &pk.to_string_lossy(),
        &format!("{sha}:{}", job.pkgdir),
    ]);
    if proc::run(&argv, Some(&job.repo.path))? != 0 {
        return gbs(format!("can't export {} of {}", job.pkgdir, job.commit));
    }
    let untar = proc::argv(&[
        "tar",
        "-xf",
        &pk.to_string_lossy(),
        "-C",
        &job.export_dir.to_string_lossy(),
    ]);
    if proc::run(&untar, None)? != 0 {
        return gbs("failed to extract the packaging files");
    }
    Ok(())
}

/// Exports the packaging files (and the source archive) of a native package.
///
/// # Errors
/// Fails if git or the compressor fails, or the spec cannot be read.
pub fn export(job: &NativeJob) -> Result<()> {
    let sha = job.repo.out(&[
        "rev-parse",
        "--verify",
        &format!("{}^{{commit}}", job.commit),
    ])?;
    let sha = sha.trim();
    let spec_text = job
        .repo
        .out(&["show", &format!("{sha}:{}", job.spec)])
        .map_err(|_| {
            Error::Gbs(format!(
                "Can't parse spec: can't get {}:{}",
                job.commit, job.spec
            ))
        })?;
    let parsed = spec::parse(&spec_text);
    if parsed.name.is_empty() {
        return gbs(format!("can't parse Name from spec file {}", job.spec));
    }
    std::fs::create_dir_all(job.export_dir).map_err(|e| io(job.export_dir, &e))?;
    std::fs::create_dir_all(job.tmp_dir).map_err(|e| io(job.tmp_dir, &e))?;
    extract_packaging(job, sha)?;
    let spec_name = job.spec.rsplit('/').next().unwrap_or(job.spec);
    let spec_path = job.export_dir.join(spec_name);
    let vcs = job.vcs_tag.replace("%(commit)s", sha);
    std::fs::write(&spec_path, set_vcs_tag(&spec_text, &vcs)).map_err(|e| io(&spec_path, &e))?;
    if job.create_tarball {
        let archive = parsed.source.rsplit('/').next().unwrap_or_default();
        if archive.is_empty() {
            return gbs("the spec file has no Source tag to name the source archive");
        }
        crate::log::info(&format!(
            "Creating (native) source archive {archive} from '{}'",
            job.commit
        ));
        make_archive(
            job,
            sha,
            &format!("{}-{}/", parsed.name, parsed.version),
            archive,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::set_vcs_tag;

    #[test]
    fn existing_tag_keeps_layout() {
        assert_eq!(
            set_vcs_tag("Name: a\nVCS:    old\n", "n"),
            "Name: a\nVCS:    n\n"
        );
    }

    #[test]
    fn new_tag_is_aligned_below_name() {
        assert_eq!(
            set_vcs_tag("Name:       a\nX: 1\n", "n"),
            "Name:       a\nVCS:        n\nX: 1\n"
        );
        assert_eq!(set_vcs_tag("Name: a\n", "n"), "Name: a\nVCS:  n\n");
    }

    #[test]
    fn spec_without_name_is_unchanged() {
        assert_eq!(set_vcs_tag("Version: 1\n", "n"), "Version: 1\n");
    }
}
