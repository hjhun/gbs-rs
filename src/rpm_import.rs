//! In-process port of the common path of `git-import-srpm` as used by `gbs import`.
//!
//! Handled: a `.src.rpm` imported into a clean (or new) repository, with or
//! without an upstream archive, as upstream branch + packaging branch + tags.
//! Everything else (native or orphan packaging, unapplied patch import,
//! zip archives, bare repositories, `--allow-same-version`, gbp.conf settings,
//! missing rpm tools, ...) is reported as [`Outcome::Unsupported`] before the
//! repository is touched, and the caller runs the real `git-import-srpm`.
use crate::error::{gbs, Result};
use crate::log;
use crate::rpm_ch::gbp_conf_has_settings;
use crate::rpm_patches;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What `gbs import` passes to `git-import-srpm`.
pub struct Options {
    /// Path of the source package.
    pub srpm: PathBuf,
    /// `--packaging-dir`.
    pub packaging_dir: String,
    /// `--upstream-branch`.
    pub upstream_branch: String,
    /// `--upstream-tag` (gbp format).
    pub upstream_tag: String,
    /// `--tmp-dir`.
    pub tmp_dir: PathBuf,
    /// `--filter`.
    pub filters: Vec<String>,
    /// `--pristine-tar`.
    pub pristine_tar: bool,
    /// `--upstream-vcs-tag`.
    pub vcs_tag: Option<String>,
    /// `--allow-same-version`.
    pub allow_same_version: bool,
    /// `--native`.
    pub native: bool,
    /// `--orphan-packaging`.
    pub orphan_packaging: bool,
    /// False for `--no-patch-import`.
    pub patch_import: bool,
}

/// Result of an attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Imported, or skipped because the version already exists.
    Done,
    /// The patches did not apply; the sources are imported without them
    /// (`git-import-srpm` exits with 2 here).
    PatchesFailed,
    /// Not handled in process; nothing was modified.
    Unsupported(String),
}

const VENDOR: &str = "vendor";
const PACKAGING_TAG: &str = "%(vendor)s/%(version)s";
const PACKAGING_BRANCH: &str = "master";

macro_rules! unsupported {
    ($($t:tt)*) => {
        return Ok(Outcome::Unsupported(format!($($t)*)))
    };
}

struct Out {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn run(
    prog: &str,
    args: &[&str],
    cwd: &Path,
    env: &[(&str, &str)],
    stdin: Option<&str>,
) -> Option<Out> {
    let mut c = Command::new(prog);
    c.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    if stdin.is_some() {
        c.stdin(Stdio::piped());
    } else {
        c.stdin(Stdio::null());
    }
    let mut child = c.spawn().ok()?;
    if let Some(s) = stdin {
        use std::io::Write;
        child.stdin.take()?.write_all(s.as_bytes()).ok()?;
    }
    let o = child.wait_with_output().ok()?;
    Some(Out {
        ok: o.status.success(),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    })
}

fn git_ok(repo: &Path, args: &[&str]) -> Result<String> {
    git_env(repo, args, &[], None)
}

fn git_env(
    repo: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&str>,
) -> Result<String> {
    match run("git", args, repo, env, stdin) {
        Some(o) if o.ok => Ok(o.stdout),
        Some(o) => gbs(format!(
            "Git command failed: git {}: {}",
            args.join(" "),
            o.stderr.trim()
        )),
        None => gbs("failed to run git"),
    }
}

fn git_try(repo: &Path, args: &[&str]) -> Option<String> {
    run("git", args, repo, &[], None)
        .filter(|o| o.ok)
        .map(|o| o.stdout)
}

/// Python's `fmt % dict` for the keys a tag format may use.
fn format_fields(fmt: &str, fields: &BTreeMap<&str, String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = fmt;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix('%') {
            out.push('%');
            rest = r;
        } else {
            let r = rest.strip_prefix('(')?;
            let end = r.find(")s")?;
            out.push_str(fields.get(&r[..end])?);
            rest = &r[end + 2..];
        }
    }
    out.push_str(rest);
    Some(out)
}

struct Version {
    name: String,
    epoch: Option<String>,
    version: String,
    release: String,
}

impl Version {
    fn full(&self) -> String {
        let mut v = String::new();
        if let Some(e) = self.epoch.as_deref().filter(|e| !e.is_empty()) {
            v.push_str(&format!("{e}:"));
        }
        v.push_str(&self.version);
        if !self.release.is_empty() {
            v.push_str(&format!("-{}", self.release));
        }
        v
    }

    fn tag(&self, fmt: &str) -> Option<String> {
        let mut f: BTreeMap<&str, String> = BTreeMap::new();
        f.insert("upstreamversion", self.version.clone());
        f.insert("release", self.release.clone());
        if let Some(e) = &self.epoch {
            f.insert("epoch", e.clone());
        }
        f.insert("vendor", VENDOR.into());
        f.insert("version", self.full());
        Some(format_fields(fmt, &f)?.replace('~', "_").replace(':', "%"))
    }
}

/// `parse_archive_filename`: (base name, archive format).
fn archive_info(filename: &str) -> (String, Option<&'static str>) {
    let split: Vec<&str> = filename.split('.').collect();
    if split.len() > 1 {
        let last = split[split.len() - 1];
        let base = |n: usize| split[..split.len() - n].join(".");
        match last {
            "tgz" | "tbz2" | "tlz" | "txz" => return (base(1), Some("tar")),
            "tar" => return (base(1), Some("tar")),
            "zip" => return (base(1), Some("zip")),
            "gz" | "bz2" | "lzma" | "xz" => {
                if split.len() > 2 && ["tar", "zip"].contains(&split[split.len() - 2]) {
                    let f = if split[split.len() - 2] == "tar" {
                        "tar"
                    } else {
                        "zip"
                    };
                    return (base(2), Some(f));
                }
                return (base(1), None);
            }
            _ => {}
        }
    }
    (filename.to_string(), None)
}

fn rpmspec(spec: &Path, args: &[&str]) -> Option<String> {
    let dir = spec.parent()?;
    let mut a: Vec<&str> = args.to_vec();
    let s = spec.file_name()?.to_str()?;
    a.push(s);
    run("rpmspec", &a, dir, &[], None)
        .filter(|o| o.ok)
        .map(|o| o.stdout)
}

struct Spec {
    ver: Version,
    packager: Option<String>,
    /// `Source` number -> file name
    sources: BTreeMap<i64, String>,
    has_patches: bool,
    /// `Patch` number (-1 without one) -> file name
    patches: Vec<(i64, String)>,
}

fn parse_spec(spec: &Path) -> Option<Spec> {
    let q = rpmspec(
        spec,
        &[
            "-q",
            "--srpm",
            "--qf",
            "%{NAME}\\n%{EPOCH}\\n%{VERSION}\\n%{RELEASE}\\n%{PACKAGER}\\n[%{PATCH}\\n]",
        ],
    )?;
    let mut l = q.lines();
    let name = l.next()?.to_string();
    let epoch = l.next()?.to_string();
    let version = l.next()?.to_string();
    let release = l.next()?.to_string();
    let packager = l.next()?.to_string();
    let has_patches = l.next().is_some();
    let expanded = rpmspec(spec, &["-P"])?;
    let tag = Regex::new(r"(?i)^(source|patch)([0-9]+)?\s*:\s*(\S(?:.*\S)?)\s*$").ok()?;
    let directive = Regex::new(
        r"^%(package|description|prep|build|install|clean|check|pre|preun|post|postun|verifyscript|files|changelog|triggerin|triggerpostin|triggerun|triggerpostun)([0-9]+)?(\s|$)",
    )
    .ok()?;
    let mut sources = BTreeMap::new();
    let mut patches = Vec::new();
    for line in expanded.lines() {
        if directive.is_match(line) {
            break;
        }
        if let Some(m) = tag.captures(line) {
            let is_source = m[1].eq_ignore_ascii_case("source");
            let default = if is_source { 0 } else { -1 };
            let num = m
                .get(2)
                .map_or(Some(default), |n| n.as_str().parse().ok())?;
            let value = m[3].rsplit('/').next().unwrap_or("").to_string();
            if is_source {
                sources.insert(num, value);
            } else {
                patches.push((num, value));
            }
        }
    }
    Some(Spec {
        ver: Version {
            name,
            epoch: (epoch != "(none)").then_some(epoch),
            version,
            release,
        },
        packager: (packager != "(none)").then_some(packager),
        sources,
        has_patches,
        patches,
    })
}

fn guess_orig(spec: &Spec) -> Option<String> {
    let mut orig: Option<String> = None;
    for file in spec.sources.values() {
        let (base, fmt) = archive_info(file);
        if base.starts_with(&spec.ver.name) && fmt.is_some() {
            return Some(file.clone());
        } else if orig.is_none() && fmt.is_some() {
            orig = Some(file.clone());
        }
    }
    orig
}

/// Python's `line.split(None, 5)`.
fn split_none_5(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line.trim_start();
    while out.len() < 5 && !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        out.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// Top level directory of an archive, as `UpstreamSource._determine_prefix`.
fn tar_prefix(archive: &Path, cwd: &Path) -> Option<String> {
    let o = run(
        "tar",
        &["-t", "-v", "-f", archive.to_str()?],
        cwd,
        &[],
        None,
    )
    .filter(|o| o.ok)?;
    let re = Regex::new(r"^(?:\./|\.\./)*").ok()?;
    let mut tops: Vec<(char, String)> = Vec::new();
    for line in o.stdout.lines() {
        let f = split_none_5(line);
        let typ = f.first()?.chars().next()?;
        let name = (*f.last()?).to_string();
        let stripped = re.replace(&name, "").into_owned();
        let top = match stripped.split_once('/') {
            None => (typ, name),
            Some((first, _)) => ('d', first.to_string()),
        };
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    (tops.len() == 1 && tops[0].0 == 'd').then(|| tops.remove(0).1)
}

fn copy_dir_files(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        std::fs::copy(e.path(), to.join(e.file_name()))?;
    }
    Ok(())
}

struct Ident {
    name: String,
    email: String,
}

fn commit_dir(
    repo: &Path,
    gitdir: &Path,
    dir: &Path,
    msg: &str,
    branch: &str,
    other_parents: &[String],
    author: &Option<Ident>,
) -> Result<String> {
    let index = gitdir.join("gbp_index");
    let _ = std::fs::remove_file(&index);
    let env = [
        ("GIT_INDEX_FILE", index.to_string_lossy().into_owned()),
        ("GIT_WORK_TREE", dir.to_string_lossy().into_owned()),
        ("GIT_DIR", gitdir.to_string_lossy().into_owned()),
    ];
    let env_ref: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    git_env(dir, &["add", "-f", "-A", "."], &env_ref, None)?;
    let tree = git_env(dir, &["write-tree"], &env_ref, None)?
        .trim()
        .to_string();
    let _ = std::fs::remove_file(&index);
    let refname = format!("refs/heads/{branch}");
    let cur = git_try(repo, &["rev-parse", "--quiet", "--verify", &refname])
        .map(|s| s.lines().next().unwrap_or("").trim().to_string());
    let mut parents: Vec<String> = cur.iter().cloned().collect();
    for p in other_parents {
        let sha = git_ok(repo, &["rev-parse", "--quiet", "--verify", p])?
            .trim()
            .to_string();
        if !parents.contains(&sha) {
            parents.push(sha);
        }
    }
    let mut args: Vec<&str> = vec!["commit-tree", &tree];
    for p in &parents {
        args.push("-p");
        args.push(p);
    }
    let mut cenv: Vec<(&str, &str)> = Vec::new();
    if let Some(a) = author {
        cenv.push(("GIT_AUTHOR_NAME", &a.name));
        cenv.push(("GIT_AUTHOR_EMAIL", &a.email));
    }
    let commit = git_env(repo, &args, &cenv, Some(msg))?.trim().to_string();
    let mut up = vec!["update-ref", &refname, &commit];
    if let Some(c) = &cur {
        up.push(c);
    }
    git_ok(repo, &up)?;
    Ok(commit)
}

/// `import_spec_patches`: false if a patch did not apply (HEAD is restored).
fn import_patches(
    repo: &Path,
    gitdir: &Path,
    pkg_dir: &Path,
    plan: &rpm_patches::Plan,
    spec_name: &str,
    packaging_dir: &str,
    packager: &Option<Ident>,
) -> Result<bool> {
    let _ = gitdir;
    let orig_head = git_ok(repo, &["rev-parse", "HEAD"])?.trim().to_string();
    let apply = || -> Result<()> {
        for p in &plan.series {
            let path = pkg_dir.join(&p.file);
            let path_s = path.to_string_lossy().into_owned();
            let info = mailinfo(repo, &path)?;
            let get = |k: &str| info.0.get(k).cloned();
            let (mut name, mut email, mut date) = (get("author"), get("email"), get("date"));
            if name.as_deref().unwrap_or("").is_empty() || email.as_deref().unwrap_or("").is_empty()
            {
                if let Some(a) = packager {
                    log::warning(&format!(
                        "Patch '{}' has no authorship information, using '{} <{}>'",
                        p.file, a.name, a.email
                    ));
                    name = Some(a.name.clone());
                    email = Some(a.email.clone());
                    date = None;
                } else {
                    log::warning(&format!("Patch '{}' has no authorship information", p.file));
                }
            }
            let subject = get("subject").unwrap_or_else(|| subject_from_filename(&p.file));
            let strip = format!("-p{}", p.strip);
            git_ok(repo, &["apply", "--index", &strip, &path_s])?;
            let tree = git_ok(repo, &["write-tree"])?.trim().to_string();
            let head = git_ok(repo, &["rev-parse", "HEAD"])?.trim().to_string();
            let msg = format!("{subject}\n\n{}", info.1);
            let mut env: Vec<(&str, &str)> = Vec::new();
            for (k, v) in [
                ("GIT_AUTHOR_NAME", &name),
                ("GIT_AUTHOR_EMAIL", &email),
                ("GIT_AUTHOR_DATE", &date),
            ] {
                if let Some(v) = v.as_deref().filter(|v| !v.is_empty()) {
                    env.push((k, v));
                }
            }
            let commit = git_env(repo, &["commit-tree", &tree, "-p", &head], &env, Some(&msg))?
                .trim()
                .to_string();
            git_ok(
                repo,
                &[
                    "update-ref",
                    "-m",
                    &format!("gbp-pq import {path_s}"),
                    "HEAD",
                    &commit,
                ],
            )?;
        }
        Ok(())
    };
    if apply().is_err() {
        git_ok(repo, &["reset", "--quiet", "--hard", &orig_head, "--"])?;
        log::error("Patch(es) didn't apply, you need apply and commit manually");
        return Ok(false);
    }
    log::info("Removing imported patch files from spec and packaging dir");
    let dir = repo.join(packaging_dir);
    for p in &plan.series {
        let _ = std::fs::remove_file(dir.join(&p.file));
    }
    std::fs::write(dir.join(spec_name), &plan.new_spec)?;
    git_ok(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            &format!(
                "\nAutoremove imported patches from packaging\n\nRemoved all imported patches from {spec_name}\nand patch files from the packaging dir.\n"
            ),
            "-a",
        ],
    )?;
    Ok(true)
}

/// `git mailinfo -k`: the header fields (lower-cased keys) and the body.
fn mailinfo(repo: &Path, patch: &Path) -> Result<(BTreeMap<String, String>, String)> {
    let body = tempfile::NamedTempFile::new()?;
    let out = Command::new("git")
        .args(["mailinfo", "-k"])
        .arg(body.path())
        .arg("/dev/null")
        .current_dir(repo)
        .stdin(std::fs::File::open(patch)?)
        .stderr(Stdio::null())
        .output()?;
    let mut info = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.contains(':') {
            if let Some((h, v)) = line.split_once(' ') {
                let key = h.trim_end_matches(':').to_lowercase();
                info.insert(key, v.trim().to_string());
            }
        }
    }
    Ok((
        info,
        String::from_utf8_lossy(&std::fs::read(body.path())?).into_owned(),
    ))
}

fn subject_from_filename(file: &str) -> String {
    let base = match file.rsplit_once('.') {
        Some((b, e)) if e == "diff" || e == "patch" => b,
        _ => file,
    };
    let s = base.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
    if s.is_empty() { base } else { s }.to_string()
}

fn force_to_branch_head(repo: &Path, branch: &str) -> Result<()> {
    let cur = git_try(repo, &["symbolic-ref", "--short", "HEAD"]).map(|s| s.trim().to_string());
    if cur.as_deref() == Some(branch) {
        git_ok(repo, &["reset", "--quiet", "--hard", branch, "--"])?;
    } else {
        git_ok(repo, &["checkout", "--quiet", branch])?;
    }
    Ok(())
}

/// Imports the source package like `git-import-srpm` would.
///
/// # Errors
/// Fails once the repository has been modified and a step cannot complete.
pub fn run_import(o: &Options) -> Result<Outcome> {
    let cwd = std::env::current_dir()?;
    let srpm = crate::util::abspath(&o.srpm);
    if !srpm.is_file() || !srpm.to_string_lossy().ends_with(".src.rpm") {
        unsupported!("not a .src.rpm file");
    }
    if o.native || o.orphan_packaging || o.allow_same_version {
        unsupported!("option needs git-import-srpm");
    }
    if run("rpm2cpio", &["--version"], &cwd, &[], None).is_none()
        || run("cpio", &["--version"], &cwd, &[], None).is_none()
        || run("rpmspec", &["--version"], &cwd, &[], None).is_none()
    {
        unsupported!("rpm tools not installed");
    }
    // the repository: the current directory, or a new one named after the package
    let in_repo = git_try(&cwd, &["rev-parse", "--show-cdup"]);
    if matches!(&in_repo, Some(c) if !c.trim().is_empty()) {
        unsupported!("not at the top of the work tree");
    }
    if in_repo.is_some() {
        if git_try(&cwd, &["rev-parse", "--is-bare-repository"]).is_some_and(|b| b.trim() == "true")
        {
            unsupported!("bare repository");
        }
        if gbp_conf_has_settings_in(&cwd) {
            unsupported!("gbp.conf present");
        }
    } else if gbp_conf_has_settings_in(&cwd) {
        unsupported!("gbp.conf present");
    }
    let tmp = tempfile::Builder::new()
        .prefix("import-srpm")
        .tempdir_in(&o.tmp_dir)?;
    let extract = tmp.path().join("pkgextract_");
    std::fs::create_dir_all(&extract)?;
    log::info(&format!("Extracting src rpm to '{}'", extract.display()));
    let x = Command::new("sh")
        .arg("-c")
        .arg("rpm2cpio \"$1\" | cpio -id")
        .arg("sh")
        .arg(&srpm)
        .current_dir(&extract)
        .output()?;
    if !x.status.success() {
        return gbs(format!(
            "Failed to unpack {}: {}",
            srpm.display(),
            String::from_utf8_lossy(&x.stderr).trim()
        ));
    }
    let header_name = run(
        "rpm",
        &[
            "-qp",
            "--nosignature",
            "--qf",
            "%{NAME}",
            srpm.to_str().unwrap_or(""),
        ],
        &cwd,
        &[],
        None,
    )
    .filter(|o| o.ok)
    .map(|o| o.stdout);
    let Some(header_name) = header_name else {
        unsupported!("cannot read the rpm header");
    };
    let mut files: Vec<String> = std::fs::read_dir(&extract)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    let preferred = format!("{header_name}.spec");
    let specs: Vec<&String> = if files.contains(&preferred) {
        vec![&preferred]
    } else {
        files.iter().filter(|f| f.ends_with(".spec")).collect()
    };
    if specs.len() != 1 {
        unsupported!("cannot pick a spec file");
    }
    let spec_name = specs[0].clone();
    let Some(spec) = parse_spec(&extract.join(&spec_name)) else {
        unsupported!("cannot parse the spec file");
    };
    let orig_present_for_patches = guess_orig(&spec).is_some();
    let patch_plan = if spec.has_patches && o.patch_import && orig_present_for_patches {
        let text = std::fs::read_to_string(extract.join(&spec_name)).unwrap_or_default();
        let Some(p) = rpm_patches::plan(&text, &spec.patches) else {
            unsupported!("patch import");
        };
        if p.series.iter().any(|f| !extract.join(&f.file).is_file()) {
            unsupported!("patch file missing");
        }
        Some(p)
    } else {
        None
    };
    let orig = guess_orig(&spec);
    if let Some(f) = &orig {
        if archive_info(f).1 != Some("tar") {
            unsupported!("archive format of {f}");
        }
        if !extract.join(f).is_file() {
            unsupported!("source archive missing");
        }
    }
    if o.pristine_tar && run("pristine-tar", &["--help"], &cwd, &[], None).is_none() {
        unsupported!("pristine-tar not installed");
    }
    // everything that can be checked without touching the repository is done
    let Some(upstream_tag) = spec.ver.tag(&o.upstream_tag) else {
        unsupported!("unusable upstream tag format");
    };
    let Some(packaging_tag) = spec.ver.tag(PACKAGING_TAG) else {
        unsupported!("unusable packaging tag format");
    };
    let origsrc = tmp.path().join("origsrc_");
    let pkg_base = tmp.path().join("packaging_");
    let pkg_dir = pkg_base.join(&o.packaging_dir);
    std::fs::create_dir_all(&origsrc)?;
    std::fs::create_dir_all(&pkg_dir)?;
    let mut unpacked = origsrc.clone();
    if let Some(f) = &orig {
        let archive = extract.join(f);
        let Some(prefix) = tar_prefix(&archive, &cwd) else {
            unsupported!("cannot list the archive or no single top directory");
        };
        let mut args: Vec<String> = o.filters.iter().map(|f| format!("--exclude={f}")).collect();
        args.extend([
            "-C".into(),
            origsrc.to_string_lossy().into_owned(),
            "-a".into(),
            "-xf".into(),
            archive.to_string_lossy().into_owned(),
        ]);
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        if !run("tar", &a, &cwd, &[], None).is_some_and(|o| o.ok) {
            return gbs(format!("Couldn't unpack \"{}\"", archive.display()));
        }
        let d = origsrc.join(&prefix);
        if !prefix.is_empty() && d.is_dir() {
            unpacked = d;
        }
    }
    for f in &files {
        if Some(f) == orig.as_ref() {
            continue;
        }
        std::fs::copy(extract.join(f), pkg_dir.join(f))?;
    }
    // -- from here on the repository is used --
    let (repo, created) = if in_repo.is_some() {
        (cwd.clone(), false)
    } else {
        let r = cwd.join(&spec.ver.name);
        log::info("No git repository found, creating one.");
        std::fs::create_dir_all(&r)?;
        git_ok(&r, &["init", "--quiet"])?;
        (r, true)
    };
    let has_commits = git_try(&repo, &["rev-parse", "--quiet", "--verify", "HEAD"]).is_some();
    if !created && has_commits {
        let st = git_ok(&repo, &["status", "--porcelain"])?;
        if !st.trim().is_empty() {
            log::error("Repository has uncommitted changes, commit these first: ");
            return gbs(st.trim().to_string());
        }
    }
    let gitdir = {
        let g = git_ok(&repo, &["rev-parse", "--absolute-git-dir"])?;
        PathBuf::from(g.trim())
    };
    let tag_exists = |t: &str| {
        git_try(
            &repo,
            &["show-ref", "--verify", "--quiet", &format!("refs/tags/{t}")],
        )
        .is_some()
    };
    if tag_exists(&packaging_tag) {
        log::warning(&format!("Version {} already imported.", spec.ver.full()));
        return Ok(Outcome::Done);
    }
    let author = spec.packager.as_deref().and_then(|p| {
        let m = Regex::new(r"^(?P<name>.*[^ ])\s*<(?P<email>\S*)>")
            .ok()?
            .captures(p.trim())?;
        Some(Ident {
            name: m["name"].to_string(),
            email: m["email"].to_string(),
        })
    });
    if author.is_none() {
        log::debug("Couldn't determine packager info");
    }
    let mut upstream_commit: Option<String> = None;
    if orig.is_some() {
        upstream_commit = git_try(
            &repo,
            &[
                "rev-parse",
                "--quiet",
                "--verify",
                &format!("{upstream_tag}^0"),
            ],
        )
        .filter(|_| tag_exists(&upstream_tag))
        .map(|s| s.trim().to_string());
        if upstream_commit.is_none() {
            log::info(&format!(
                "Tag {upstream_tag} not found, importing Upstream upstream sources"
            ));
            let branch_exists = git_try(
                &repo,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{}", o.upstream_branch),
                ],
            )
            .is_some();
            if !branch_exists {
                log::info(&format!(
                    "Will create missing branch '{}'",
                    o.upstream_branch
                ));
            }
            let msg = format!("Upstream version {}", spec.ver.version);
            let parents: Vec<String> = o.vcs_tag.iter().map(|t| format!("{t}^{{}}")).collect();
            let c = commit_dir(
                &repo,
                &gitdir,
                &unpacked,
                &format!("Imported {msg}"),
                &o.upstream_branch,
                &parents,
                &author,
            )?;
            git_ok(&repo, &["tag", "-m", &msg, &upstream_tag, &c])?;
            if o.pristine_tar {
                let tarball = extract.join(orig.as_deref().unwrap_or(""));
                let r = format!("refs/heads/{}", o.upstream_branch);
                match run(
                    "pristine-tar",
                    &["commit", tarball.to_str().unwrap_or(""), &r],
                    &repo,
                    &[],
                    None,
                ) {
                    Some(x) if x.ok => {}
                    _ => return gbs("Couldn't commit to pristine-tar"),
                }
            }
            upstream_commit = Some(c);
        }
    } else {
        log::info("No orig source archive imported");
    }
    log::info("Importing packaging files");
    let branch_exists = git_try(
        &repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{PACKAGING_BRANCH}"),
        ],
    )
    .is_some();
    if !branch_exists {
        log::info(&format!("Will create missing branch '{PACKAGING_BRANCH}'"));
    }
    let msg = format!("{VENDOR} release {}", spec.ver.full());
    let mut commit = if let Some(up) = &upstream_commit {
        let sub = unpacked.join(&o.packaging_dir);
        copy_dir_files(&pkg_dir, &sub)?;
        let c = commit_dir(
            &repo,
            &gitdir,
            &unpacked,
            &format!("Imported {msg}"),
            PACKAGING_BRANCH,
            std::slice::from_ref(up),
            &author,
        )?;
        force_to_branch_head(&repo, PACKAGING_BRANCH)?;
        c
    } else {
        commit_dir(
            &repo,
            &gitdir,
            &pkg_base,
            &format!("Imported {msg}"),
            PACKAGING_BRANCH,
            &[],
            &author,
        )?
    };
    if let (Some(plan), Some(_)) = (&patch_plan, &upstream_commit) {
        log::info(&format!("Importing patches to '{PACKAGING_BRANCH}' branch"));
        if !import_patches(
            &repo,
            &gitdir,
            &pkg_dir,
            plan,
            &spec_name,
            &o.packaging_dir,
            &author,
        )? {
            return Ok(Outcome::PatchesFailed);
        }
        commit = PACKAGING_BRANCH.to_string();
    }
    git_ok(&repo, &["tag", "-m", &msg, &packaging_tag, &commit])?;
    force_to_branch_head(&repo, PACKAGING_BRANCH)?;
    log::info(&format!(
        "Version '{}' imported under '{}'",
        spec.ver.full(),
        spec.ver.name
    ));
    Ok(Outcome::Done)
}

fn gbp_conf_has_settings_in(repo: &Path) -> bool {
    gbp_conf_has_settings(repo, &["import-srpm", "import"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_formats() {
        let v = Version {
            name: "x".into(),
            epoch: Some("2".into()),
            version: "1.0~rc1".into(),
            release: "3".into(),
        };
        assert_eq!(
            v.tag("upstream/%(upstreamversion)s").unwrap(),
            "upstream/1.0_rc1"
        );
        assert_eq!(
            v.tag("%(vendor)s/%(version)s").unwrap(),
            "vendor/2%1.0_rc1-3"
        );
        assert_eq!(v.tag("%(nope)s"), None);
        assert_eq!(v.tag("100%%").unwrap(), "100%");
    }

    #[test]
    fn archive_names() {
        assert_eq!(archive_info("a.b.tar.xz"), ("a.b".into(), Some("tar")));
        assert_eq!(archive_info("a.tgz"), ("a".into(), Some("tar")));
        assert_eq!(archive_info("a.zip"), ("a".into(), Some("zip")));
        assert_eq!(archive_info("a.manifest"), ("a.manifest".into(), None));
        assert_eq!(archive_info("a.xz"), ("a".into(), None));
    }
}
