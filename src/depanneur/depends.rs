//! \`depanneur --depends\`: computes the build-dependency and reverse
//! dependency tables of the packages in a source tree and writes them as XML.
use super::arch_policy;
use super::buildconf::read_config_dist;
use super::depsolve::Solver;
use super::dirdeps::createdirdeps;
use super::graph::{depsort, reverse_deps};
use super::repocache::{refresh_repo, RefreshOptions};
use super::repomd::{createrepomddeps, Fetcher};
use super::rpmspec::{parse, Source};
use crate::log;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What \`depanneur\` would receive on its command line.
#[derive(Debug, Clone, Default)]
pub struct DependsOptions {
    pub arch: String,
    pub dist: String,
    pub configdir: Option<String>,
    /// \`$TIZEN_BUILD_ROOT\`.
    pub build_root: PathBuf,
    pub repos: Vec<String>,
    pub path: String,
    pub packaging_dir: String,
    pub style: String,
    pub include_all: bool,
    pub commit: String,
    pub tarfile: bool,
    pub exclude: Vec<String>,
    pub local_only: bool,
    pub use_higher_deps: bool,
}

/// Result of \`run\`.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The XML files were written.
    Done,
    /// The input needs behaviour this port does not have; run the Perl tool.
    External(String),
}

#[derive(Clone)]
struct Pack {
    subpacks: Vec<String>,
    filename: String,
}

/// Reads \`packaging_dir\` from \`[general]\` of a per-repository \`.gbs.conf\`.
fn local_packaging_dir(base: &Path, default: &str) -> String {
    let Ok(text) = std::fs::read_to_string(base.join(".gbs.conf")) else {
        return default.to_string();
    };
    let mut in_general = false;
    for line in text.lines() {
        let l = line.trim();
        if let Some(sec) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_general = sec == "general";
        } else if in_general {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim() == "packaging_dir" {
                    return v.trim().to_string();
                }
            }
        }
    }
    default.to_string()
}

fn find_specs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let p = e.path();
        let is_link = e.file_type().is_ok_and(|t| t.is_symlink());
        if p.is_dir() && !is_link {
            find_specs(&p, out);
        } else if p.is_file() && p.to_string_lossy().ends_with(".spec") {
            out.push(p);
        }
    }
}

/// Spec files of one git tree (\`fill_packs_from_git\`).
fn specs_of_tree(base: &Path, o: &DependsOptions) -> Vec<String> {
    let dir = local_packaging_dir(base, &o.packaging_dir);
    if o.include_all {
        let mut v = Vec::new();
        find_specs(&base.join(&dir), &mut v);
        return v.iter().map(|p| p.display().to_string()).collect();
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(base)
        .arg("show")
        .arg(format!("{}:{dir}", o.commit))
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    if !lines.next().is_some_and(|l| l.starts_with("tree")) {
        return Vec::new();
    }
    lines
        .filter(|l| l.ends_with(".spec"))
        .map(|l| format!("{}/{dir}/{l}", base.display()))
        .collect()
}

/// \`File::Find\` over \`root\`, handing every directory that holds a \`.git\` to \`f\`.
pub(super) fn walk_git_trees(root: &Path, f: &mut dyn FnMut(&Path)) {
    if root.join(".git").exists() {
        f(root);
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_symlink()) {
            if p.join(".git").exists() {
                f(&p);
            }
        } else if p.is_dir() {
            walk_git_trees(&p, f);
        }
    }
}

/// `get_pack_list_from_local_repo`: main packages the local repository
/// holds sub-packages of.
fn local_pack_list<'a>(
    local_cache: &str,
    sub_to_main: &'a BTreeMap<String, String>,
) -> std::collections::HashSet<&'a str> {
    let mut seen = std::collections::HashSet::new();
    let mut out = std::collections::HashSet::new();
    for line in local_cache.lines() {
        let Some(rest) = line.strip_prefix("F:") else {
            continue;
        };
        let Some(key) = id_key(rest) else { continue };
        if !seen.insert(key.to_string()) {
            continue;
        }
        let Some((name, _)) = key.rsplit_once('.') else {
            continue;
        };
        if let Some(so) = sub_to_main.get(name) {
            out.insert(so.as_str());
        }
    }
    out
}

/// The `name.arch` in front of the first `-<digits>/<digits>/<digits>: `.
fn id_key(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    for (i, _) in s.match_indices('-') {
        let mut j = i + 1;
        let mut groups = 0;
        while groups < 3 {
            let st = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j == st {
                break;
            }
            groups += 1;
            if groups < 3 {
                if b.get(j) != Some(&b'/') {
                    break;
                }
                j += 1;
            }
        }
        if groups == 3 && s[j..].starts_with(": ") {
            return Some(&s[..i]);
        }
    }
    None
}

fn xml_file(
    out: &mut String,
    order: &[&String],
    table: &BTreeMap<String, Vec<String>>,
    subpacks: &BTreeMap<String, Vec<String>>,
) {
    out.push_str("<builddepinfo>\n");
    for p in order {
        let _ = writeln!(out, "<package name= \"{p}\">");
        let _ = writeln!(out, "<source>{p}</source>");
        let mut deps = table.get(*p).cloned().unwrap_or_default();
        deps.sort();
        for d in deps {
            let _ = writeln!(out, "<pkgdep>{d}</pkgdep>");
        }
        let mut subs = subpacks.get(*p).cloned().unwrap_or_default();
        subs.sort();
        for s in subs {
            let _ = writeln!(out, "<subpkg>{s}</subpkg>");
        }
        out.push_str("</package>\n");
    }
    out.push_str("</builddepinfo>\n");
}

fn write_xml(dir: &Path, name: &str, body: &str, tarfile: bool) -> Result<(), String> {
    let xml = dir.join(format!("{name}.xml"));
    std::fs::write(&xml, body).map_err(|e| format!("{} - {e}", xml.display()))?;
    if tarfile {
        let st = Command::new("tar")
            .current_dir(dir)
            .args(["-zcf", &format!("{name}.tar.gz"), &format!("{name}.xml")])
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            let _ = std::fs::remove_file(&xml);
        }
    }
    Ok(())
}

/// Runs \`depanneur --depends\`.
///
/// # Errors
/// Fails with the message depanneur would print before exiting non-zero.
#[allow(clippy::too_many_lines)]
pub fn run(o: &DependsOptions, fetcher: &dyn Fetcher) -> Result<Outcome, String> {
    if o.style != "git" {
        return Ok(Outcome::External(format!(
            "style '{}' is not supported",
            o.style
        )));
    }
    let build_root = &o.build_root;
    let archs = arch_policy(&o.arch).ok_or_else(|| format!("{} not support", o.arch))?;
    let dist_configs = o
        .configdir
        .clone()
        .unwrap_or_else(|| format!("{}/meta/dist", build_root.display()));
    let hostarch = crate::util::hostarch();
    let mut cfg = read_config_dist(
        Some(&o.dist),
        Some(&archs.join(":")),
        Some(&dist_configs),
        &hostarch,
    )?;
    cfg.macros.push("%define opensuse_bs 0".into());
    let mut spec_cfg = cfg.spec_config();
    spec_cfg.macros = cfg.macros.clone();

    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let package_path = if Path::new(&o.packaging_dir).is_dir() && Path::new(".git").exists() {
        cwd
    } else if o.path.is_empty() {
        build_root.join("packages")
    } else {
        std::fs::canonicalize(&o.path).unwrap_or_else(|_| PathBuf::from(&o.path))
    };
    log::info(&format!(
        "start generate packages depends from: {} ({})",
        package_path.display(),
        o.style
    ));
    log::info("Starting generate depends ... ");

    let mut spec_files: Vec<String> = Vec::new();
    walk_git_trees(&package_path, &mut |base| {
        let prj = base
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if o.exclude.contains(&prj) {
            return;
        }
        spec_files.extend(specs_of_tree(base, o));
    });
    if spec_files.is_empty() {
        return Err(format!(
            "No source package found at {}",
            package_path.display()
        ));
    }

    log::info("retrieving repo metadata...");
    let local_repo = build_root.join(format!("local/repos/{}/{}/RPMS", o.dist, o.arch));
    let mut cache = String::new();
    let mut local_cache = String::new();
    if local_repo.is_dir() {
        let Ok(t) = createdirdeps(&local_repo.display().to_string()) else {
            return Ok(Outcome::External(
                "the local repository has packages that are not rpm".into(),
            ));
        };
        local_cache.push_str(&t);
        local_cache.push_str("D:\n");
        cache.push_str(&local_cache);
    }
    if o.repos.is_empty() {
        return Ok(Outcome::External(
            "repositories come from local.yaml".into(),
        ));
    }
    let cache_dir = build_root.join("local/cache");
    let mut repos_ok = true;
    for repo in &o.repos {
        let listed =
            if repo.starts_with('/') && !Path::new(repo).join("repodata/repomd.xml").exists() {
                match createdirdeps(repo) {
                    Ok(t) => Ok(t),
                    Err(e) => {
                        return Ok(Outcome::External(e));
                    }
                }
            } else {
                createrepomddeps(repo, &cache_dir, fetcher)
            };
        match listed {
            Ok(t) => {
                cache.push_str(&t);
                cache.push_str("D:\n");
            }
            Err(e) => {
                eprint!("{e}");
                repos_ok = false;
            }
        }
    }
    if !repos_ok {
        return Err("repo cache creation failed...".into());
    }

    log::info("parsing package data...");
    let mut packs: BTreeMap<String, Pack> = BTreeMap::new();
    let mut sub_to_main: BTreeMap<String, String> = BTreeMap::new();
    for spec in &spec_files {
        let p = parse(&spec_cfg, Source::File(Path::new(spec)), None);
        let Some(name) = p.fields.get("name").cloned() else {
            continue;
        };
        if p.exclarch.as_ref().is_some_and(|e| !e.contains(&archs[0])) {
            log::warning(&format!(
                "{name}: build arch not compatible: {}",
                p.exclarch.clone().unwrap_or_default().join(" ")
            ));
            continue;
        }
        if p.badarch.as_ref().is_some_and(|b| b.contains(&archs[0])) {
            log::warning(&format!(
                "{name}: build arch not compatible: {}",
                p.badarch.clone().unwrap_or_default().join(" ")
            ));
            continue;
        }
        if o.exclude.contains(&name) {
            continue;
        }
        for s in &p.subpacks {
            sub_to_main.insert(s.clone(), name.clone());
        }
        packs.insert(
            name,
            Pack {
                subpacks: p.subpacks,
                filename: spec.clone(),
            },
        );
    }
    let to_build: BTreeMap<String, Pack> = if o.local_only {
        let local = local_pack_list(&local_cache, &sub_to_main);
        packs
            .iter()
            .filter(|(n, _)| local.contains(n.as_str()))
            .map(|(n, p)| (n.clone(), p.clone()))
            .collect()
    } else {
        packs
    };
    if to_build.is_empty() {
        log::warning("no available packages to generate depends.");
        return Ok(Outcome::Done);
    }

    log::info("building repo metadata ...");
    let mut repo = refresh_repo(
        &cache,
        &RefreshOptions {
            archs: &archs,
            exportfilter: &cfg.exportfilter,
            dofileprovides: !cfg.fileprovides.is_empty(),
            use_higher_deps: o.use_higher_deps,
        },
    )?;
    repo.index(&cfg.fileprovides);
    let mut solver = Solver::new(&cfg, repo);

    log::info("package dependency resolving ...");
    let mut pkgdeps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, pack) in &to_build {
        let d = parse(&spec_cfg, Source::File(Path::new(&pack.filename)), None);
        let Ok(bdeps) = solver.get_build(&d.subpacks, &d.deps) else {
            continue;
        };
        let mut deps: Vec<String> = Vec::new();
        for dep in bdeps {
            if let Some(so) = sub_to_main.get(&dep) {
                if so != name && !deps.contains(so) {
                    deps.push(so.clone());
                }
            }
        }
        pkgdeps.insert(name.clone(), deps);
    }
    for name in to_build.keys() {
        pkgdeps.entry(name.clone()).or_default();
    }
    let names: Vec<String> = to_build.keys().cloned().collect();
    let Some(order) = depsort(&pkgdeps, &names) else {
        return Ok(Outcome::External(
            "the packages have a dependency cycle".into(),
        ));
    };
    let pkgrdeps = reverse_deps(&pkgdeps, &order);

    let out_dir = build_root.join(format!("local/depends/{}/{}", o.dist, o.arch));
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let sorted: Vec<&String> = to_build.keys().collect();
    let subpacks: BTreeMap<String, Vec<String>> = to_build
        .iter()
        .map(|(k, v)| (k.clone(), v.subpacks.clone()))
        .collect();
    let stem = |kind: &str| format!("{}_{}_{kind}", o.dist, o.arch);
    let mut body = String::new();
    xml_file(&mut body, &sorted, &pkgdeps, &subpacks);
    write_xml(&out_dir, &stem("pkgdepends"), &body, o.tarfile)?;
    let mut rbody = String::new();
    xml_file(&mut rbody, &sorted, &pkgrdeps, &subpacks);
    write_xml(&out_dir, &stem("revpkgdepends"), &rbody, o.tarfile)?;
    log::info(&format!(
        "The dependence XML file has been generated in {}/",
        out_dir.display()
    ));
    Ok(Outcome::Done)
}
