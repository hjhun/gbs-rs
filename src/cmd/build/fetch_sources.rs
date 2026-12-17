//! `--full-build` / `--deps-build`: reference configuration and source download.
use super::{conf_name, gbs_tmpdir, manifest};

/// Default manifest repository; override with \`GBS_MANIFEST_URL\`.
const DEFAULT_MANIFEST_URL: &str = "https://git.tizen.org/cgit/scm/manifest";
use crate::cli::BuildArgs;
use crate::conf::{ini::Ini, Config, Profile, Section};
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::repo::RepoParser;
use crate::safe_url::SafeUrl;
use crate::util::{self, expanduser, s};
use crate::{http, log, proc};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn data_file(name: &str) -> String {
    let dir = std::env::var("GBS_DATA_DIR").unwrap_or_else(|_| "/usr/share/gbs".into());
    format!("{dir}/{name}")
}

fn snapshot_url(snapshot: Option<&str>) -> Result<String> {
    let Some(snap) = snapshot else {
        return Ok(String::new());
    };
    let base = "http://download.tizen.org/snapshots/tizen";
    let dir = ["3.0-mobile", "3.0-tv", "3.0-wearable", "3.0-ivi", "unified"]
        .into_iter()
        .find(|d| snap.starts_with(&format!("tizen-{d}")));
    let Some(dir) = dir else {
        return gbs(format!("unkown snapshot: {snap}, please check"));
    };
    let url = format!("{base}/{dir}/{snap}");
    if http::get_text(&url)?.is_none() {
        return gbs(format!(
            "specified snapshot: {url} does not exist, please check"
        ));
    }
    Ok(url)
}

fn ref_mapping() -> Result<HashMap<String, String>> {
    let dir = PathBuf::from(expanduser("~/.ref-gbs/git-ref-mapping"));
    let xml = dir.join("git-ref-mapping.xml");
    let code = if xml.exists() {
        proc::run(&proc::argv(&["git", "pull"]), Some(&dir))?
    } else {
        std::fs::create_dir_all(&dir)?;
        proc::run(
            &[
                String::from("git"),
                "clone".into(),
                "https://git.tizen.org/cgit/scm/git-ref-mapping".into(),
                s(&dir),
            ],
            None,
        )?
    };
    if code != 0 {
        log::warning("failed to refresh git-ref-mapping");
    }
    let text = std::fs::read_to_string(&xml)?;
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| Error::Gbs(format!("Not well formed xml {}: {e}", xml.display())))?;
    let mut out = HashMap::new();
    for b in doc.descendants().filter(|n| n.has_tag_name("branch")) {
        if matches!(b.attribute("name"), Some("tizen_unified" | "tizen_3.0")) {
            if let (Some(k), Some(v)) = (
                b.attribute("OBS_project"),
                b.attribute("OBS_staging_project"),
            ) {
                out.insert(k.to_string(), v.rsplit(':').next().unwrap_or(v).to_string());
            }
        }
    }
    Ok(out)
}

/// Reads one section of mapping.conf, keeping the case of its keys.
fn mapping_section(text: &str, name: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(h) = line.strip_prefix('[') {
            inside = h.trim_end_matches(']') == name;
        } else if inside && !line.starts_with(['#', ';']) {
            if let Some((k, v)) = line.split_once('=') {
                out.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    out
}

fn render_autoconf(
    mapping: &str,
    refs: &HashMap<String, String>,
    arch: &str,
    snapshot: &str,
    full_build: bool,
) -> String {
    let get = |sec: &str, key: &str| {
        mapping_section(mapping, sec)
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    };
    let default = match arch {
        "armv7l" | "aarch64" => "profile.unified_standard",
        "i586" | "x86_64" => "profile.unified_emulator",
        _ => "profile.error",
    };
    let mut c = format!("[general]\nfallback_to_native = true\nprofile = {default}\n");
    for (k, v) in mapping_section(mapping, "obs_mapping") {
        let id = refs.get(&v).map(String::as_str).unwrap_or("latest");
        let (Some(mut prefix), Some(repos)) = (get("prefix_mapping", &k), get("repo_mapping", &k))
        else {
            continue;
        };
        if id == "latest" {
            prefix = format!(
                "{}/",
                prefix.rsplit_once('/').map_or(prefix.as_str(), |p| p.0)
            );
        }
        let mut url = format!("{prefix}{id}");
        let parent = |u: &str| u.rsplit_once('/').map(|p| p.0.to_string());
        if !snapshot.is_empty() && parent(&url) == parent(snapshot) {
            url = snapshot.to_string();
        }
        let bid = url.rsplit('/').next().unwrap_or("").to_string();
        for repo in repos.split(',') {
            let _ = write!(c, "[repo.{k}_{repo}]\nurl = {url}/repos/{repo}/packages/\n[repo.{k}_{repo}_source]\nurl = {url}/builddata/manifest/{bid}_{repo}.xml\n[repo.{k}_{repo}_debug]\nurl = {url}/repos/{repo}/debug/\n[repo.{k}_{repo}_depends]\nurl = {url}/builddata/depends/dep_graph/{repo}/{arch}/\n[repo.{k}_{repo}_pkgs]\nurl = {url}/builddata/depends/{v}_{repo}_{arch}_revpkgdepends.xml\n");
        }
    }
    for (k, mut v) in mapping_section(mapping, "profile_mapping") {
        if full_build {
            if let Some(i) = v.find(&format!("repo.{k}")) {
                v.truncate(i.saturating_sub(1));
            }
        }
        let _ = write!(c, "[profile.{k}]\nrepos = {v}\n");
        if let Some(src) = get("source_mapping", &k) {
            let a: Vec<&str> = src.split(',').collect();
            if let [source, depends, pkgs, ..] = a[..] {
                let _ = write!(c, "source = {source}\ndepends = {depends}\npkgs = {pkgs}\n");
            }
        }
        c.push_str("obs = obs.tizen\n");
        if let Some(osc) = get("osc_mapping", &k) {
            if let Some((prj, repo)) = osc.split_once(',') {
                let _ = write!(c, "obs_prj = {prj}\nobs_repo = {repo}\n");
            }
        }
    }
    c.push_str(
        "[obs.tizen]\nurl = https://build.tizen.org\nuser = obs_viewer\npasswd = obs_viewer\n",
    );
    c
}

/// Writes `~/.gbs.conf.auto` pointing at the reference snapshots and loads it.
pub fn create_autoconf(
    conf: &mut Config,
    arch: &str,
    snapshot: Option<&str>,
    full_build: bool,
) -> Result<()> {
    let snap = snapshot_url(snapshot)?;
    log::info("sync git-ref-mapping from review.tizen.org to get reference binary id");
    let refs = ref_mapping()?;
    let path = data_file("mapping.conf");
    let mapping = std::fs::read_to_string(&path).map_err(|e| Error::Gbs(format!("{path}: {e}")))?;
    Ini::parse(&mapping, &path)?;
    let out = PathBuf::from(expanduser("~/.gbs.conf.auto"));
    std::fs::write(
        &out,
        render_autoconf(&mapping, &refs, arch, &snap, full_build),
    )?;
    conf.add(&out)
}

/// Maps between OBS package names, source rpm names and Gerrit project names.
#[derive(Default)]
struct NameMapper {
    pkg2src: HashMap<String, String>,
    pkg2subpkg: HashMap<String, String>,
    src2pkg: HashMap<String, String>,
    src2gerrit: HashMap<String, String>,
}

impl NameMapper {
    fn parse(pkgxml: &str, primary: &str) -> NameMapper {
        let mut m = NameMapper::default();
        match roxmltree::Document::parse(pkgxml) {
            Ok(doc) => {
                for p in doc.descendants().filter(|n| n.has_tag_name("package")) {
                    let Some(name) = p.attribute("name") else {
                        continue;
                    };
                    for c in p.children() {
                        let text = c.text().unwrap_or("").to_string();
                        if c.has_tag_name("source") {
                            m.src2pkg.insert(text.clone(), name.to_string());
                            m.pkg2src.insert(name.to_string(), text);
                        } else if c.has_tag_name("subpkg")
                            && !text.ends_with("debugsource")
                            && !text.ends_with("debuginfo")
                        {
                            m.pkg2subpkg.insert(name.to_string(), text);
                            break;
                        }
                    }
                }
            }
            Err(_) => log::warning("Not well formed xml pkgxml"),
        }
        match roxmltree::Document::parse(primary) {
            Ok(doc) => {
                for p in doc
                    .root_element()
                    .children()
                    .filter(|n| n.tag_name().name() == "package")
                {
                    let child = |t: &str| p.children().find(|n| n.tag_name().name() == t);
                    let name = child("name").and_then(|n| n.text());
                    let vcs = child("version")
                        .and_then(|n| n.attribute("vcs"))
                        .and_then(|v| v.split_once('#'));
                    if let (Some(n), Some((g, _))) = (name, vcs) {
                        m.src2gerrit.insert(n.to_string(), g.to_string());
                    }
                }
            }
            Err(_) => log::warning("Not well formed xml primaryxml"),
        }
        m
    }

    fn gerrit_by_obs(&self, obs: &str) -> Option<&String> {
        let src = self.pkg2src.get(obs)?;
        self.src2gerrit
            .get(src)
            .or_else(|| self.src2gerrit.get(self.pkg2subpkg.get(obs)?))
    }

    fn gerrit_by_src(&self, src: &str) -> Option<&String> {
        self.src2gerrit
            .get(src)
            .or_else(|| self.gerrit_by_obs(self.src2pkg.get(src)?))
    }
}

/// Git checkouts below `dir` and the spec files in their packaging dirs.
fn find_git_dirs(dir: &Path, paths: &mut Vec<PathBuf>, specs: &mut Vec<PathBuf>) -> Result<()> {
    if dir.join(".git").exists() {
        paths.push(dir.to_path_buf());
        specs.extend(crate::cmd::speccheck::find_specs(
            &dir.join("packaging"),
            None,
        ));
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            find_git_dirs(&p, paths, specs)?;
        }
    }
    Ok(())
}

/// Keeps or drops `<project ... path="x" ... revision=...>` lines of a repo manifest.
fn filter_manifest(
    text: &str,
    exclude: Option<&BTreeSet<String>>,
    only: Option<&BTreeSet<String>>,
) -> String {
    let re = regex::Regex::new(r#"path="([^"]*)""#).expect("static regex");
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if line.contains("revision") {
            if let Some(c) = re.captures(line) {
                if exclude.is_some_and(|e| e.contains(&c[1]))
                    || only.is_some_and(|o| !o.contains(&c[1]))
                {
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

fn sync_source(
    exclude: Option<&BTreeSet<String>>,
    only: Option<&BTreeSet<String>>,
    manifest: &SafeUrl,
    dir: &Path,
) -> Result<()> {
    if only.is_some_and(BTreeSet::is_empty) {
        return Ok(());
    }
    let url =
        std::env::var("GBS_MANIFEST_URL").unwrap_or_else(|_| DEFAULT_MANIFEST_URL.to_string());
    let mdir = manifest::manifests_dir(dir);
    if !mdir.join(".git").exists() {
        std::fs::create_dir_all(&mdir)?;
        let clone = proc::argv(&[
            "git",
            "clone",
            "-q",
            "-b",
            "tizen",
            &url,
            &mdir.to_string_lossy(),
        ]);
        if proc::run(&clone, Some(dir))? != 0 {
            return gbs(format!(
                "failed to run {} in {}",
                clone.join(" "),
                dir.display()
            ));
        }
    }
    let Some(projects) = http::get_text(manifest.as_str())? else {
        log::error(&format!("manifest {manifest} not found"));
        return Ok(());
    };
    log::info(&format!("use {manifest} as projects.xml"));
    let filtered = filter_manifest(&projects, exclude, only);
    let list = manifest::load(&mdir, "unified_standard.xml", &filtered)?;
    manifest::sync(dir, &list)
}

fn required<'a>(s: &'a Option<Section>, key: &str) -> Result<&'a SafeUrl> {
    match s {
        Some(sec) => Ok(&sec.url),
        None => gbs(format!(
            "full build/deps build option must specify {key} repo in gbs.conf"
        )),
    }
}

/// Downloads the sources to build into a temporary directory and returns it.
pub fn prepare(
    conf: &Config,
    a: &BuildArgs,
    profile: &mut Profile,
    workdir: &Path,
) -> Result<tempfile::TempDir> {
    let source = required(&profile.source, "source")?.clone();
    let pkgs_url = required(&profile.pkgs, "pkgs")?.clone();
    let dest = util::temp_dir(expanduser("~"), "gbs-build")?;
    let key = conf_name(&profile.name);
    // The profile's own binary repository carries the build conf and primary.xml.
    let repo_url = match profile
        .repos
        .iter()
        .find(|r| r.name == format!("repo.{key}"))
        .or(profile.repos.first())
    {
        Some(r) => r.url.clone(),
        None => return gbs("No package repository specified."),
    };
    let cache = util::temp_dir(gbs_tmpdir(conf), "gbscache")?;
    let parser = RepoParser::new(&[repo_url], cache.path())?;
    let Some(found) = &parser.buildconf else {
        return gbs("failed to get build conf from repos, please use snapshot repo or specify build config using -D option");
    };
    let distconf = dest.path().join(format!("{key}.conf"));
    std::fs::copy(found, &distconf)?;
    log::info(&format!(
        "build conf has been downloaded at:\n      {}",
        distconf.display()
    ));
    profile.buildconf = Some(s(&distconf));
    let Some(pkgxml) = http::get_text(pkgs_url.as_str())? else {
        return gbs(format!("get pkg xml from {pkgs_url} failed"));
    };
    let names = NameMapper::parse(&pkgxml, parser.primary.as_deref().unwrap_or(""));
    let excluded: Vec<&str> = a.exclude.as_deref().unwrap_or("").split(',').collect();
    let (mut paths, mut specs) = (Vec::new(), Vec::new());
    find_git_dirs(workdir, &mut paths, &mut specs)?;
    let mut local = BTreeSet::new();
    for spec_file in specs {
        let name = match crate::spec::parse_file(&spec_file) {
            Ok(sp) => sp.name,
            Err(e) => {
                log::warning(&format!("spec parse failed. {e}"));
                continue;
            }
        };
        if excluded.contains(&name.as_str()) {
            continue;
        }
        let pkg = if a.full_build {
            names.gerrit_by_src(&name)
        } else {
            names.src2pkg.get(&name)
        };
        match pkg {
            Some(p) => {
                local.insert(p.clone());
            }
            None => log::error(&format!("package {name} parse failed")),
        }
    }
    if a.full_build {
        sync_source(Some(&local), None, &source, dest.path())?;
    } else {
        if local.is_empty() {
            return gbs("deps build option must has local packages");
        }
        let base = required(&profile.depends, "depends")?;
        let re = regex::Regex::new(r"label: '([^'\n]*)'").expect("static regex");
        let mut deps = BTreeSet::new();
        for pkg in &local {
            let url = format!("{base}{pkg}.full_edges.vis_input.js");
            let Some(body) = http::get_text(&url)? else {
                log::error(&format!("get depends from {url} failed"));
                continue;
            };
            deps.extend(
                re.captures_iter(&body)
                    .map(|c| c[1].to_string())
                    .filter(|d| d != pkg),
            );
        }
        log::info(&format!(
            "what depends on number:{} --> {deps:?}",
            deps.len()
        ));
        let mut wanted = BTreeSet::new();
        for d in &deps {
            match names.gerrit_by_obs(d) {
                Some(g) => {
                    wanted.insert(g.clone());
                }
                None => log::warning(&format!("can not get gerrit name for pkg:{d}")),
            }
        }
        sync_source(None, Some(&wanted), &source, dest.path())?;
    }
    for p in paths {
        let _ = Repo::open(&p);
        let target = dest.path().join(p.file_name().unwrap_or_default());
        if proc::run(
            &[
                String::from("cp"),
                "-a".into(),
                "--".into(),
                s(&p),
                s(&target),
            ],
            None,
        )? != 0
        {
            return gbs(format!("failed to copy {}", p.display()));
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAP: &str = "[obs_mapping]
unified = Tizen:Unified
[prefix_mapping]
unified = http://d/unified/tizen-unified_
[repo_mapping]
unified = standard
[profile_mapping]
unified_standard = repo.base_standard,repo.unified_standard,repo.unified_standard_debug
[source_mapping]
unified_standard = repo.s,repo.d,repo.p
[osc_mapping]
unified_standard = Tizen:Unified,standard
";
    #[test]
    fn autoconf_with_reference_id() {
        let refs = HashMap::from([("Tizen:Unified".to_string(), "20260101.1".to_string())]);
        let c = render_autoconf(MAP, &refs, "armv7l", "", false);
        assert!(
            c.contains("url = http://d/unified/tizen-unified_20260101.1/repos/standard/packages/")
        );
        assert!(c.contains("source = repo.s\ndepends = repo.d\npkgs = repo.p"));
        assert!(c.contains("obs_repo = standard"));
        Ini::parse(&c, "auto").unwrap();
    }
    #[test]
    fn autoconf_latest_snapshot_and_full_build() {
        let c = render_autoconf(
            MAP,
            &HashMap::new(),
            "x86_64",
            "http://d/unified/tizen-unified_9",
            true,
        );
        assert!(c.contains("profile = profile.unified_emulator"));
        assert!(c.contains("tizen-unified_9/repos/standard"));
        assert!(c.contains("repos = repo.base_standard\n"));
    }
    #[test]
    fn names() {
        let m = NameMapper::parse("<r><package name='p'><source>s</source></package><package name='q'><source>t</source><subpkg>u</subpkg></package></r>",
            "<metadata><package><name>s</name><version vcs='platform/s#abc'/></package><package><name>u</name><version vcs='platform/u#abc'/></package></metadata>");
        assert_eq!(m.gerrit_by_src("s").unwrap(), "platform/s");
        assert_eq!(m.gerrit_by_obs("q").unwrap(), "platform/u");
        assert!(m.gerrit_by_src("zzz").is_none());
    }
    #[test]
    fn manifest_filter() {
        let x = "<m>\n<project path=\"a\" revision=\"1\"/>\n<project path=\"b\" revision=\"2\"/>\n</m>\n";
        let set = BTreeSet::from(["a".to_string()]);
        assert!(!filter_manifest(x, Some(&set), None).contains("\"a\""));
        assert!(!filter_manifest(x, None, Some(&set)).contains("\"b\""));
    }
    #[test]
    fn unknown_snapshot() {
        assert!(snapshot_url(Some("nope")).is_err());
        assert_eq!(snapshot_url(None).unwrap(), "");
    }
}
