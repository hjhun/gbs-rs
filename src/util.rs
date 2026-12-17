//! Path helpers, temp locations, spec discovery and the editor launcher.
use crate::conf::Config;
use crate::error::{gbs, Result};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Expands a leading `~` to `$HOME`.
pub fn expanduser(p: &str) -> String {
    match (p.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{home}{rest}")
        }
        _ => p.to_string(),
    }
}

/// Makes a path absolute and removes `.` / `..` lexically (like `os.path.abspath`).
pub fn abspath(p: impl AsRef<Path>) -> PathBuf {
    let joined = std::env::current_dir().unwrap_or_default().join(p);
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Directories searched for installed data files, in order.
pub const DATA_DIRS: [&str; 2] = ["/usr/share/gbs-rs", "/usr/share/gbs"];

/// Locates an installed data file such as `mapping.conf`.
///
/// `env_dir` (from `GBS_DATA_DIR`) wins without checking. Otherwise the first of
/// `dirs` that has the file is used; when none has it, the first directory is
/// returned so error messages name the preferred install location.
pub fn find_data_file(env_dir: Option<&str>, dirs: &[&str], name: &str) -> PathBuf {
    if let Some(dir) = env_dir {
        return Path::new(dir).join(name);
    }
    dirs.iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.exists())
        .unwrap_or_else(|| Path::new(dirs.first().copied().unwrap_or(".")).join(name))
}

/// [`find_data_file`] with `GBS_DATA_DIR` and the standard install directories.
pub fn data_file(name: &str) -> PathBuf {
    find_data_file(
        std::env::var("GBS_DATA_DIR").ok().as_deref(),
        &DATA_DIRS,
        name,
    )
}

/// Path as an owned string (lossy).
pub fn s(p: impl AsRef<Path>) -> String {
    p.as_ref().to_string_lossy().into_owned()
}

/// Replaces `${key}` placeholders using `vars`.
///
/// # Errors
/// Fails on a placeholder that is not in `vars`.
pub fn substitute(value: &str, vars: &[(&str, String)]) -> Result<String> {
    let re = regex::Regex::new(r"\$\{([^}]+)\}").expect("static regex");
    let mut bad = None;
    let out = re.replace_all(value, |c: &regex::Captures| {
        match vars.iter().find(|(k, _)| *k == &c[1]) {
            Some((_, v)) => v.clone(),
            None => {
                bad = Some(c[1].to_string());
                String::new()
            }
        }
    });
    match bad {
        Some(k) => Err(crate::error::Error::Config(format!(
            "unknown key: '{k}'. Supportted keys are {}",
            vars.iter().map(|v| v.0).collect::<Vec<_>>().join(" ")
        ))),
        None => Ok(out.into_owned()),
    }
}

/// Converts `${name}` to the `%(name)s` form that git-buildpackage expects.
pub fn to_gbp_format(value: &str) -> String {
    let re = regex::Regex::new(r"\$\{([^}]+)\}").expect("static regex");
    re.replace_all(value, "%(${1})s").into_owned()
}

/// Creates a self-deleting directory named `<prefix>*` inside `parent`.
///
/// # Errors
/// Fails if the directory cannot be created.
pub fn temp_dir(parent: impl AsRef<Path>, prefix: &str) -> Result<tempfile::TempDir> {
    let parent = parent.as_ref();
    std::fs::create_dir_all(parent)?;
    Ok(tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?)
}

/// Current user name.
pub fn username() -> String {
    let out = Command::new("id").arg("-un").output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => std::env::var("USER").unwrap_or_default(),
    }
}

/// Machine architecture as reported by `uname -m`.
pub fn hostarch() -> String {
    let out = Command::new("uname").arg("-m").output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Returns the content of `rev:path` in the repository at `git_path`, if it exists.
pub fn show_file_from_rev(git_path: &Path, path: &str, rev: &str) -> Option<String> {
    crate::git::Repo {
        path: git_path.to_path_buf(),
    }
    .try_out(&["show", &format!("{rev}:{path}")])
}

/// Finds the spec files of a project: (main spec, other specs), relative to `git_path`.
///
/// `commit == "WC.UNTRACKED"` looks at the work tree, anything else at that revision.
///
/// # Errors
/// Fails if no spec file exists or `given` is not found.
pub fn guess_spec(
    git_path: &Path,
    packaging_dir: &str,
    given: Option<&str>,
    commit: &str,
) -> Result<(String, Vec<String>)> {
    let git_path = abspath(git_path);
    let repo = crate::git::Repo {
        path: git_path.clone(),
    };
    let wc = commit == "WC.UNTRACKED";
    let mut dir = packaging_dir.to_string();
    if wc {
        if let Ok(target) = std::fs::read_link(git_path.join(&dir)) {
            dir = s(target);
        }
    } else {
        let object = format!("{commit}:{dir}");
        let out = repo.try_out(&["show", &object]).unwrap_or_default();
        if !out.is_empty() && !out.starts_with(&format!("tree {object}")) {
            dir = out; // packaging_dir is a symlink
        }
    }
    let mut specs: Vec<String> = if wc {
        let mut v = Vec::new();
        if let Ok(rd) = std::fs::read_dir(git_path.join(&dir)) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(".spec") {
                    v.push(s(Path::new(&dir).join(name)));
                }
            }
        }
        v.sort();
        v
    } else {
        let listing = repo
            .try_out(&["ls-tree", "--name-only", commit, &format!("{dir}/")])
            .unwrap_or_default();
        listing
            .lines()
            .filter(|l| l.ends_with(".spec"))
            .map(str::to_string)
            .collect()
    };
    let mut spec = None;
    if let Some(g) = given {
        let cand = s(Path::new(&dir).join(g));
        let exists = if wc {
            git_path.join(&cand).exists()
        } else {
            repo.try_out(&["ls-tree", commit, &cand, "--name-only"])
                .is_some_and(|o| !o.is_empty())
        };
        if !exists {
            return if wc {
                gbs(format!("No such spec file {cand}"))
            } else {
                gbs(format!("No such spec file {cand} in {commit}"))
            };
        }
        spec = Some(cand);
    }
    if specs.is_empty() {
        return gbs(format!(
            "can't find any spec file under packaging dir: {dir}"
        ));
    }
    let main = spec.unwrap_or_else(|| {
        let project = git_path.file_name().map(s).unwrap_or_default();
        let preferred = s(Path::new(&dir).join(format!("{project}.spec")));
        if specs.contains(&preferred) {
            preferred
        } else {
            specs[0].clone()
        }
    });
    specs.retain(|x| *x != main);
    Ok((main, specs))
}

/// Warns about (or announces) uncommitted and untracked files before an export.
///
/// # Errors
/// Fails if `commit` does not resolve or git status fails.
pub fn git_status_checker(
    repo: &crate::git::Repo,
    commit: Option<&str>,
    include_all: bool,
) -> Result<()> {
    if let Some(c) = commit {
        repo.out(&["rev-parse", "--verify", c])?;
    }
    let (untracked, changed) = repo.status()?;
    if untracked.is_empty() && changed.is_empty() {
        return Ok(());
    }
    let (log, verb): (fn(&str), &str) = if include_all {
        (crate::log::info, "would")
    } else {
        (crate::log::warning, "would NOT")
    };
    if !untracked.is_empty() {
        log(&format!(
            "the following untracked files {verb} be included:\n   {}",
            untracked.join("\n   ")
        ));
    }
    if !changed.is_empty() {
        log(&format!(
            "the following uncommitted changes {verb} be included:\n   {}",
            changed.join("\n   ")
        ));
    }
    if !include_all {
        crate::log::warning("you can specify '--include-all' option to include these uncommitted and untracked files.");
    }
    Ok(())
}

/// The configured editor command line.
pub fn editor_cmd(conf: &Config) -> String {
    let configured = conf.get("general", "editor").unwrap_or_default();
    if !configured.is_empty() {
        return configured;
    }
    std::env::var("EDITOR")
        .ok()
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "vi".into())
}

/// Opens the editor on a temp file seeded with `initial`.
/// Returns the new content, or an empty string if the file was not modified.
///
/// # Errors
/// Fails if the temp file cannot be used or the editor cannot be started.
pub fn edit(conf: &Config, initial: &str) -> Result<String> {
    let file = tempfile::NamedTempFile::new()?.into_temp_path();
    std::fs::write(&file, initial)?;
    let before = std::fs::metadata(&file)?.modified()?;
    // The editor setting is a command line (e.g. "code --wait"), so a shell is
    // intended here; the file name is passed as a positional parameter.
    Command::new("sh")
        .arg("-c")
        .arg(format!("{} \"$1\"", editor_cmd(conf)))
        .arg("sh")
        .arg(&file)
        .status()?;
    let meta = std::fs::metadata(&file);
    match meta.and_then(|m| m.modified()) {
        Ok(after) if after != before => Ok(std::fs::read_to_string(&file)?),
        _ => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abspath_collapses_dots() {
        assert_eq!(abspath("/a/b/../c/./d"), PathBuf::from("/a/c/d"));
    }
    #[test]
    fn substitution() {
        let v = [("tmpdir", "/t".to_string())];
        assert_eq!(substitute("${tmpdir}/x", &v).unwrap(), "/t/x");
        assert!(substitute("${nope}", &v).is_err());
        assert_eq!(
            to_gbp_format("up/${upstreamversion}"),
            "up/%(upstreamversion)s"
        );
    }
    fn tree(names: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("packaging")).unwrap();
        for n in names {
            std::fs::write(d.path().join("packaging").join(n), "").unwrap();
        }
        d
    }
    #[test]
    fn guess_spec_in_work_copy() {
        let d = tree(&["b.spec", "a.spec", "x.txt"]);
        let (main, rest) = guess_spec(d.path(), "packaging", None, "WC.UNTRACKED").unwrap();
        assert_eq!(
            (main.as_str(), rest),
            ("packaging/a.spec", vec!["packaging/b.spec".to_string()])
        );
        let (main, _) = guess_spec(d.path(), "packaging", Some("b.spec"), "WC.UNTRACKED").unwrap();
        assert_eq!(main, "packaging/b.spec");
    }
    #[test]
    fn guess_spec_failures() {
        assert!(guess_spec(tree(&[]).path(), "packaging", None, "WC.UNTRACKED").is_err());
        assert!(guess_spec(
            tree(&["a.spec"]).path(),
            "packaging",
            Some("z.spec"),
            "WC.UNTRACKED"
        )
        .is_err());
    }

    #[test]
    fn data_file_lookup_order() {
        let a = tree(&["mapping.conf"]);
        let b = tree(&["mapping.conf", "only-b.xml"]);
        let (da, db) = (s(a.path().join("packaging")), s(b.path().join("packaging")));
        let dirs = [da.as_str(), db.as_str()];
        // GBS_DATA_DIR wins, even when the file is missing there.
        assert_eq!(
            find_data_file(Some("/x"), &dirs, "mapping.conf"),
            Path::new("/x/mapping.conf")
        );
        // The first directory that has the file wins.
        assert_eq!(
            find_data_file(None, &dirs, "mapping.conf"),
            a.path().join("packaging/mapping.conf")
        );
        // Falls back to a later directory.
        assert_eq!(
            find_data_file(None, &dirs, "only-b.xml"),
            b.path().join("packaging/only-b.xml")
        );
        // Missing everywhere: report the preferred location.
        assert_eq!(
            find_data_file(None, &dirs, "none"),
            a.path().join("packaging/none")
        );
    }
}
