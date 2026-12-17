//! A small replacement for the `repo` tool: reads a repo-style manifest and
//! clones the projects it lists with plain `git`.
use crate::error::{gbs, Error, Result};
use crate::{log, proc};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Number of projects fetched in parallel (`sync-j` of the Tizen manifests).
const JOBS: usize = 4;
/// Include files that only carry metadata and are never synced.
const SKIPPED_INCLUDES: [&str; 2] = ["metadata.xml", "prebuilt.xml"];

/// One `<project>` entry with its remote and revision resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Clone URL.
    pub url: String,
    /// Checkout directory relative to the sync root.
    pub path: String,
    /// Branch, tag or commit to check out.
    pub revision: String,
}

#[derive(Default)]
struct State {
    remotes: HashMap<String, String>,
    default_remote: String,
    default_revision: String,
    projects: Vec<Project>,
}

fn attr(n: roxmltree::Node, name: &str) -> Option<String> {
    n.attribute(name).map(str::to_string)
}

fn walk(text: &str, dir: &Path, projects_xml: &str, st: &mut State, depth: u32) -> Result<()> {
    if depth > 8 {
        return gbs("manifest includes are nested too deeply");
    }
    let doc = roxmltree::Document::parse(text)
        .map_err(|e| Error::Gbs(format!("Not well formed manifest xml: {e}")))?;
    for n in doc
        .root_element()
        .children()
        .filter(roxmltree::Node::is_element)
    {
        match n.tag_name().name() {
            "remote" => {
                if let (Some(name), Some(fetch)) = (attr(n, "name"), attr(n, "fetch")) {
                    st.remotes.insert(name, fetch);
                }
            }
            "default" => {
                if let Some(r) = attr(n, "remote") {
                    st.default_remote = r;
                }
                if let Some(r) = attr(n, "revision") {
                    st.default_revision = r;
                }
            }
            "include" => {
                let Some(name) = attr(n, "name") else {
                    continue;
                };
                let base = name.rsplit('/').next().unwrap_or(&name);
                if SKIPPED_INCLUDES.contains(&base) {
                    continue;
                }
                if base == "projects.xml" {
                    walk(projects_xml, dir, projects_xml, st, depth + 1)?;
                } else {
                    let inc = std::fs::read_to_string(dir.join(&name))
                        .map_err(|e| Error::Gbs(format!("{}: {e}", dir.join(&name).display())))?;
                    walk(&inc, dir, projects_xml, st, depth + 1)?;
                }
            }
            "project" => {
                let Some(name) = attr(n, "name") else {
                    continue;
                };
                let remote = attr(n, "remote").unwrap_or_else(|| st.default_remote.clone());
                let Some(fetch) = st.remotes.get(&remote) else {
                    return gbs(format!(
                        "project {name}: unknown remote '{remote}' in manifest"
                    ));
                };
                st.projects.push(Project {
                    url: format!("{}/{name}", fetch.trim_end_matches('/')),
                    path: attr(n, "path").unwrap_or_else(|| name.clone()),
                    revision: attr(n, "revision").unwrap_or_else(|| st.default_revision.clone()),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Reads `top` (a file in `dir`) and its includes. A `projects.xml` include
/// is replaced by the text in `projects_xml`.
///
/// # Errors
/// Fails on unreadable or malformed manifests and unknown remotes.
pub fn load(dir: &Path, top: &str, projects_xml: &str) -> Result<Vec<Project>> {
    let text = std::fs::read_to_string(dir.join(top))
        .map_err(|e| Error::Gbs(format!("{}: {e}", dir.join(top).display())))?;
    let mut st = State::default();
    walk(&text, dir, projects_xml, &mut st, 0)?;
    Ok(st.projects)
}

fn git(args: &[&str], cwd: &Path) -> Result<bool> {
    Ok(proc::run(&proc::argv(&[&["git"], args].concat()), Some(cwd))? == 0)
}

/// Clones one project at its revision, or updates an existing checkout.
fn sync_project(root: &Path, p: &Project) -> Result<()> {
    let dir = root.join(&p.path);
    std::fs::create_dir_all(&dir)?;
    if !dir.join(".git").exists() && !git(&["init", "-q"], &dir)? {
        return gbs(format!("git init failed in {}", dir.display()));
    }
    let _ = git(&["remote", "remove", "origin"], &dir);
    if !git(&["remote", "add", "origin", &p.url], &dir)? {
        return gbs(format!("git remote add failed in {}", dir.display()));
    }
    let fetched = git(
        &[
            "fetch",
            "-q",
            "origin",
            "+refs/heads/*:refs/remotes/origin/*",
            "+refs/tags/*:refs/tags/*",
        ],
        &dir,
    )?;
    if !fetched {
        return gbs(format!("failed to fetch {}", p.url));
    }
    // A commit that no branch reaches needs an explicit fetch.
    let known = |rev: &str| {
        git(
            &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")],
            &dir,
        )
    };
    let target = if known(&format!("origin/{}", p.revision))? {
        format!("origin/{}", p.revision)
    } else if known(&p.revision)? {
        p.revision.clone()
    } else if git(&["fetch", "-q", "origin", &p.revision], &dir)? {
        "FETCH_HEAD".to_string()
    } else {
        return gbs(format!("revision {} not found in {}", p.revision, p.url));
    };
    if !git(&["checkout", "-q", "-f", "--detach", &target], &dir)? {
        return gbs(format!("failed to check out {target} in {}", dir.display()));
    }
    Ok(())
}

/// Clones all `projects` below `root`, four at a time.
///
/// # Errors
/// Fails if any project cannot be synced; the other projects are still tried.
pub fn sync(root: &Path, projects: &[Project]) -> Result<()> {
    let next = AtomicUsize::new(0);
    let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..JOBS.min(projects.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(p) = projects.get(i) else { break };
                log::debug(&format!("syncing {} ({})", p.path, p.revision));
                if let Err(e) = sync_project(root, p) {
                    failures
                        .lock()
                        .expect("lock")
                        .push(format!("{}: {e}", p.path));
                }
            });
        }
    });
    let failed = failures.into_inner().expect("lock");
    if failed.is_empty() {
        log::info(&format!("synced {} projects", projects.len()));
        return Ok(());
    }
    gbs(format!(
        "failed to sync {} project(s):\n  {}",
        failed.len(),
        failed.join("\n  ")
    ))
}

/// Directory of the manifest checkout below the sync root.
pub fn manifests_dir(root: &Path) -> PathBuf {
    root.join(".repo/manifests")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_resolve_remote_and_revision() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("_remote.xml"),
            r#"<manifest><remote name="g" fetch="ssh://h/"/></manifest>"#,
        )
        .unwrap();
        std::fs::write(
            d.path().join("top.xml"),
            r#"<manifest><include name="_remote.xml"/><default revision="main" remote="g"/>
<include name="u/metadata.xml"/><include name="u/projects.xml"/></manifest>"#,
        )
        .unwrap();
        let projects = r#"<manifest><project name="a/b" path="x/y" revision="abc"/><project name="c"/></manifest>"#;
        let p = load(d.path(), "top.xml", projects).unwrap();
        assert_eq!(
            p,
            vec![
                Project {
                    url: "ssh://h/a/b".into(),
                    path: "x/y".into(),
                    revision: "abc".into()
                },
                Project {
                    url: "ssh://h/c".into(),
                    path: "c".into(),
                    revision: "main".into()
                },
            ]
        );
    }

    #[test]
    fn unknown_remote_and_bad_xml_are_errors() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("top.xml"),
            r#"<manifest><project name="a" remote="nope"/></manifest>"#,
        )
        .unwrap();
        assert!(load(d.path(), "top.xml", "").is_err());
        std::fs::write(d.path().join("bad.xml"), "<manifest").unwrap();
        assert!(load(d.path(), "bad.xml", "").is_err());
        assert!(load(d.path(), "missing.xml", "").is_err());
    }
}
