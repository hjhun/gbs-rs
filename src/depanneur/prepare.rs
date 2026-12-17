//! Port of depanneur's package collection for `gbs build`: finding the
//! spec files of every git tree (`fill_packs_from_git`), exporting the
//! sources with the commit cache (`prepare_git`) and reading the spec
//! metadata of the result (`parse_packs`).
use super::depends::walk_git_trees;
use super::report::ExportError;
use super::rpmspec::{parse, Source, SpecConfig};
use crate::log;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Command line values that steer collection and export.
#[derive(Debug, Clone, Default)]
pub struct PrepareOptions {
    /// `$build_root/local/sources/<dist>`.
    pub pkg_path: PathBuf,
    /// `<localrepo>/<dist>/<arch>/SRPMS`.
    pub srpm_repo_path: PathBuf,
    pub commit: String,
    pub spec_commit: String,
    pub include_all: bool,
    /// `--spec`: exact name in git mode, a pattern with `--include-all`.
    pub arg_spec: String,
    pub packaging_dir: String,
    pub upstream_branch: String,
    pub upstream_tag: String,
    pub fallback_to_native: bool,
    pub squash_patches_until: String,
    pub no_patch_export: bool,
    pub with_submodules: bool,
    pub debug: bool,
    pub thread_export: bool,
    /// Directory names that are skipped.
    pub exclude: Vec<String>,
    pub not_export_source: bool,
    /// Packages from the not-export file.
    pub not_export: Vec<String>,
    pub kvm: bool,
    pub incremental: bool,
    /// The program that runs `export`; defaults to the current executable.
    pub exe: Option<PathBuf>,
    /// Upper bound of parallel exports (depanneur: online CPUs, at most 28).
    pub threads: usize,
}

/// The spec files of one git tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrePack {
    pub specs: Vec<String>,
    pub project_base_path: String,
    pub packaging_dir: String,
    pub upstream_branch: String,
    pub upstream_tag: String,
}

/// One spec file ready to be parsed (what `@packs` holds).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SpecRef {
    pub filename: String,
    pub project_base_path: String,
}

/// Reads `[general]` values of a per-repository `.gbs.conf`.
fn local_general(base: &Path) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let Ok(text) = std::fs::read_to_string(base.join(".gbs.conf")) else {
        return m;
    };
    let mut in_general = false;
    for line in text.lines() {
        let l = line.trim();
        if let Some(sec) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_general = sec == "general";
        } else if in_general && !l.starts_with(['#', ';']) {
            if let Some((k, v)) = l.split_once('=') {
                m.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    m
}

fn git_show(base: &Path, spec: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(base)
        .arg("show")
        .arg(spec)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn find_spec_files(dir: &Path, pattern: Option<&regex::Regex>, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let p = e.path();
        let is_link = e.file_type().is_ok_and(|t| t.is_symlink());
        if p.is_dir() && !is_link {
            find_spec_files(&p, pattern, out);
        } else if p.is_file() {
            let s = p.to_string_lossy().into_owned();
            let hit = match pattern {
                Some(re) => re.is_match(&s),
                None => s.ends_with(".spec"),
            };
            if hit {
                out.push(s);
            }
        }
    }
}

/// `fill_packs_from_git`.
fn pre_pack_of_tree(o: &PrepareOptions, base: &Path) -> Option<PrePack> {
    let prj = base.file_name()?.to_string_lossy().into_owned();
    if o.exclude.contains(&prj) {
        return None;
    }
    log::debug(&format!("working on {}", base.display()));
    let mut pdir = o.packaging_dir.clone();
    let mut ubranch = o.upstream_branch.clone();
    let mut utag = o.upstream_tag.clone();
    if base.join(".gbs.conf").exists() {
        log::debug(&format!("use {} own gbs.conf", base.display()));
        let g = local_general(base);
        if let Some(v) = g.get("packaging_dir") {
            pdir.clone_from(v);
        }
        if let Some(v) = g.get("upstream_branch") {
            ubranch.clone_from(v);
        }
        if let Some(v) = g.get("upstream_tag") {
            utag.clone_from(v);
        }
    }
    let b = base.display().to_string();
    let mut specs: Vec<String> = Vec::new();
    if !o.include_all || !o.spec_commit.is_empty() {
        let c = if o.spec_commit.is_empty() {
            &o.commit
        } else {
            &o.spec_commit
        };
        let text = git_show(base, &format!("{c}:{pdir}"))?;
        let first = text.split_inclusive('\n').next().unwrap_or("");
        let keep = |l: &str| l.ends_with(".spec") && (o.arg_spec.is_empty() || l == o.arg_spec);
        if first.starts_with("tree") {
            for l in text.lines().skip(1).filter(|l| keep(l)) {
                specs.push(format!("{b}/{pdir}/{l}"));
            }
        } else {
            let listing = git_show(base, &format!("{c}:{first}"))?;
            for l in listing.lines().filter(|l| keep(l)) {
                specs.push(format!("{b}/{first}/{l}"));
            }
        }
    } else {
        let re = (!o.arg_spec.is_empty())
            .then(|| regex::Regex::new(&o.arg_spec).ok())
            .flatten();
        find_spec_files(&base.join(&pdir), re.as_ref(), &mut specs);
    }
    if specs.is_empty() {
        return None;
    }
    Some(PrePack {
        specs,
        project_base_path: b,
        packaging_dir: pdir,
        upstream_branch: ubranch,
        upstream_tag: utag,
    })
}

/// Walks `package_path` for git trees (`git_wanted`).
#[must_use]
pub fn collect_pre_packs(o: &PrepareOptions, package_path: &Path) -> Vec<PrePack> {
    let mut v = Vec::new();
    walk_git_trees(package_path, &mut |base| {
        v.extend(pre_pack_of_tree(o, base));
    });
    v
}

/// `read_not_export`: lines of the file except `^s*#` ones (sic).
#[must_use]
pub fn read_not_export(file: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else {
        println!("Error: open file: {} error!", file.display());
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim_start_matches('s').starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// `$pack` entries without export: one entry per spec but with the
/// last spec's name each time (depanneur reuses one hash for all of them).
fn unexported(p: &PrePack) -> Vec<SpecRef> {
    let last = p.specs.last().cloned().unwrap_or_default();
    p.specs
        .iter()
        .map(|_| SpecRef {
            filename: last.clone(),
            project_base_path: p.project_base_path.clone(),
        })
        .collect()
}

fn git_first_line(base: &str, args: &[&str]) -> String {
    Command::new("git")
        .arg("-C")
        .arg(base)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default()
}

/// `gbs_export`: runs `export`; returns the exit status and the output lines.
fn gbs_export(o: &PrepareOptions, p: &PrePack, spec: &str, out_dir: &Path) -> (bool, Vec<String>) {
    let exe = o
        .exe
        .clone()
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("gbs"));
    let mut a: Vec<String> = Vec::new();
    if o.debug {
        a.push("--debug".into());
    }
    a.extend(["export".into(), p.project_base_path.clone()]);
    a.extend(["-o".into(), out_dir.display().to_string()]);
    a.push("--outdir-directly".into());
    a.extend(["--spec".into(), spec.to_string()]);
    if o.include_all {
        a.push("--include-all".into());
    } else {
        a.push(format!("--commit={}", o.commit));
    }
    if !p.upstream_branch.is_empty() {
        a.push(format!("--upstream-branch={}", p.upstream_branch));
    }
    if !p.upstream_tag.is_empty() {
        a.push(format!("--upstream-tag={}", p.upstream_tag));
    }
    if o.fallback_to_native {
        a.push("--fallback-to-native".into());
    }
    if !o.squash_patches_until.is_empty() {
        a.push(format!("--squash-patches-until={}", o.squash_patches_until));
    }
    if !p.packaging_dir.is_empty() {
        a.push(format!("--packaging-dir={}", p.packaging_dir));
    }
    if o.no_patch_export {
        a.push("--no-patch-export".into());
    }
    if o.with_submodules {
        a.push("--with-submodules".into());
    }
    log::debug(&format!("my_system: {} {}", exe.display(), a.join(" ")));
    let out = Command::new("sh")
        .arg("-c")
        .arg("exec \"$0\" \"$@\" 2>&1")
        .arg(&exe)
        .args(&a)
        .stdin(Stdio::null())
        .output();
    let Ok(out) = out else {
        return (false, vec!["failed to run export\n".into()]);
    };
    let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split_inclusive('\n')
        .map(str::to_string)
        .collect();
    if o.thread_export {
        lines.retain(|l| !l.contains("warning") && !l.contains("Creating"));
    }
    for l in &lines {
        print!("{l}");
    }
    (out.status.success(), lines)
}

fn rm_srpm(o: &PrepareOptions, key: &str) {
    let f = o.srpm_repo_path.join(format!("{key}.src.rpm"));
    if f.is_file() {
        let _ = std::fs::remove_file(f);
    }
}

fn cp(args: &[&str]) {
    let _ = Command::new("cp").args(args).status();
}

/// `prepare_git`: exports each spec of one tree through the commit cache.
/// Stops at the first spec that cannot be prepared, like the original.
fn prepare_git(
    o: &PrepareOptions,
    cfg: &SpecConfig,
    p: &PrePack,
    errors: &Mutex<Vec<ExportError>>,
) -> Vec<SpecRef> {
    let base = Path::new(&p.project_base_path);
    let cache_path = o.pkg_path.join("cache");
    let mut source_cache: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    let tmp = match tempfile::tempdir() {
        Ok(t) => t,
        Err(_) => return out,
    };
    for spec in &p.specs {
        let spec_file = Path::new(spec)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut spec_path = PathBuf::from(spec);
        if !o.include_all || !o.spec_commit.is_empty() {
            let without = spec
                .strip_prefix(&format!("{}/", p.project_base_path))
                .unwrap_or(spec);
            let Some(text) = git_show(base, &format!("{}:{without}", o.spec_commit)) else {
                log::warning(&format!(
                    "failed to checkout spec file from commit: {}:{without}",
                    o.spec_commit
                ));
                return out;
            };
            spec_path = tmp.path().join(&spec_file);
            if std::fs::write(&spec_path, text).is_err() {
                return out;
            }
        }
        let parsed = parse(cfg, Source::File(&spec_path), None);
        let (Some(name), Some(version), Some(release)) = (
            parsed.fields.get("name"),
            parsed.fields.get("version"),
            parsed.fields.get("release"),
        ) else {
            log::debug(&format!(
                "failed to parse spec file: {}, name,version,release fields must be present",
                spec_path.display()
            ));
            return out;
        };
        let key = format!("{name}-{version}-{release}");
        let cached_rev = std::fs::read_to_string(cache_path.join(&key))
            .map(|t| t.lines().next().unwrap_or("").to_string())
            .unwrap_or_default();
        if !base.join(".git").exists() {
            log::warning(&format!("not a git repo: {}/.git!!", base.display()));
            return out;
        }
        let current_rev = git_first_line(&p.project_base_path, &["rev-parse", &o.commit]);
        let exported_spec = o.pkg_path.join(&key).join(&spec_file);
        let skip = cached_rev == current_rev && exported_spec.exists();
        let src_key = format!("{}:{cached_rev}", p.project_base_path);
        if skip {
            source_cache.insert(src_key, o.pkg_path.join(&key).display().to_string());
        }
        if !skip || o.include_all {
            let val = if o.include_all {
                "include-all".to_string()
            } else {
                current_rev.clone()
            };
            log::info(&format!(
                "start export source from: {} ...",
                p.project_base_path
            ));
            let cur_key = format!("{}:{current_rev}", p.project_base_path);
            if !o.include_all && source_cache.contains_key(&cur_key) {
                let exported = Path::new(&source_cache[&cur_key])
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let pk = o.pkg_path.display().to_string();
                cp(&["-r", &format!("{pk}/{exported}"), &format!("{pk}/{key}")]);
                cp(&[
                    "-f",
                    &format!("{pk}/cache/{exported}"),
                    &format!("{pk}/cache/{key}"),
                ]);
                rm_srpm(o, &key);
            } else {
                let out_dir = o.pkg_path.join(&key);
                let (ok, lines) = gbs_export(o, p, &spec_file, &out_dir);
                let wrote = if ok {
                    rm_srpm(o, &key);
                    std::fs::write(cache_path.join(&key), format!("{val}\n")).is_ok()
                } else {
                    errors.lock().expect("lock").push(ExportError {
                        package_name: key.clone(),
                        package_path: p.project_base_path.clone(),
                        error_info: lines,
                    });
                    false
                };
                if !wrote {
                    let _ = std::fs::remove_file(cache_path.join(&key));
                    log::debug(&format!("{name} was not exported correctly"));
                    return out;
                }
            }
            source_cache.insert(cur_key, o.pkg_path.join(&key).display().to_string());
        }
        if exported_spec.exists() {
            out.push(SpecRef {
                filename: exported_spec.display().to_string(),
                project_base_path: p.project_base_path.clone(),
            });
        } else {
            log::warning(&format!(
                "spec file {spec_file} has not been exported to {}/{key}/ correctly, please check if there're special macros in Name/Version/Release fields",
                o.pkg_path.display()
            ));
        }
    }
    out
}

/// Result of `prepare`.
#[derive(Debug, Default)]
pub struct Prepared {
    pub packs: Vec<SpecRef>,
    pub export_errors: Vec<ExportError>,
}

/// The git branch of the main flow: validate, export (in parallel) and
/// return the spec files to parse.
///
/// # Errors
/// When no package is found or `--commit` is combined with several specs.
pub fn prepare(
    o: &PrepareOptions,
    cfg: &SpecConfig,
    package_path: &Path,
) -> Result<Prepared, String> {
    let pre = collect_pre_packs(o, package_path);
    for p in &pre {
        if p.specs.len() > 1 && o.commit != "HEAD" {
            return Err("--commit option can't be specified with multiple packages".into());
        }
    }
    if pre.is_empty() {
        return Err(format!(
            "No source package found at {}",
            package_path.display()
        ));
    }
    if o.incremental {
        return Ok(Prepared {
            packs: pre.iter().flat_map(unexported).collect(),
            export_errors: Vec::new(),
        });
    }
    log::info("prepare sources...");
    let mut packs: Vec<SpecRef> = Vec::new();
    let mut queue: Vec<&PrePack> = Vec::new();
    for p in &pre {
        if o.not_export_source {
            let name = Path::new(&p.project_base_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !o.kvm && o.not_export.contains(&name) {
                log::info(&format!("skip export {name} for accel..."));
                packs.extend(unexported(p));
                continue;
            }
        }
        queue.push(p);
    }
    let _ = std::fs::create_dir_all(o.pkg_path.join("cache"));
    let errors = Mutex::new(Vec::new());
    let results: Vec<Mutex<Vec<SpecRef>>> = queue.iter().map(|_| Mutex::new(Vec::new())).collect();
    let next = AtomicUsize::new(0);
    let workers = o.threads.clamp(1, 28).min(queue.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(p) = queue.get(i) else { break };
                *results[i].lock().expect("lock") = prepare_git(o, cfg, p, &errors);
            });
        }
    });
    for r in results {
        packs.extend(r.into_inner().expect("lock"));
    }
    Ok(Prepared {
        packs,
        export_errors: errors.into_inner().expect("lock"),
    })
}

/// `is_archive_filename`.
#[must_use]
pub fn is_archive_filename(name: &str) -> bool {
    let split: Vec<&str> = name.split('.').collect();
    if split.len() <= 1 {
        return false;
    }
    let last = split[split.len() - 1];
    if ["tgz", "tbz2", "tlz", "txz", "tar", "zip"].contains(&last) {
        return true;
    }
    ["gz", "bz2", "lzma", "xz"].contains(&last)
        && split.len() > 2
        && ["tar", "zip"].contains(&split[split.len() - 2])
}

/// A package as `parse_packs` records it.
#[derive(Debug, Clone, PartialEq)]
pub struct PackInfo {
    pub name: String,
    pub version: String,
    pub release: String,
    pub deps: Vec<String>,
    pub subpacks: Vec<String>,
    pub filename: String,
    pub skipsrcrpm: Option<String>,
    /// Basename of the smallest archive `Source` tag.
    pub source: Option<String>,
    pub project_base_path: Option<String>,
}

/// `parse_packs` (without the post-build sub-package refresh).
/// Returns the packages by name and the sub-package → main package map.
#[must_use]
pub fn parse_packs(
    cfg: &SpecConfig,
    archs: &[String],
    exclude: &[String],
    packs: &[SpecRef],
) -> (BTreeMap<String, PackInfo>, BTreeMap<String, String>) {
    let mut out: BTreeMap<String, PackInfo> = BTreeMap::new();
    let mut sub_to_main = BTreeMap::new();
    for r in packs {
        let p = parse(cfg, Source::File(Path::new(&r.filename)), None);
        let name = p.fields.get("name").cloned().unwrap_or_default();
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
        let mut sources: Vec<&String> = p
            .fields
            .iter()
            .filter(|(k, v)| k.contains("source") && is_archive_filename(v))
            .map(|(k, _)| k)
            .collect();
        let rank = |k: &str| -> i64 {
            let d: String = k
                .split_once("source")
                .map(|(_, r)| r.chars().take_while(char::is_ascii_digit).collect())
                .unwrap_or_default();
            if d.is_empty() {
                -1
            } else {
                d.parse().unwrap_or(0)
            }
        };
        sources.sort_by_key(|k| rank(k));
        if exclude.contains(&name) {
            continue;
        }
        for s in &p.subpacks {
            sub_to_main.insert(s.clone(), name.clone());
        }
        let source = sources.first().map(|k| {
            let v = &p.fields[*k];
            v.rsplit('/').next().unwrap_or(v).to_string()
        });
        out.insert(
            name.clone(),
            PackInfo {
                name,
                version: p.fields.get("version").cloned().unwrap_or_default(),
                release: p.fields.get("release").cloned().unwrap_or_default(),
                deps: p.deps.clone(),
                subpacks: p.subpacks.clone(),
                filename: r.filename.clone(),
                skipsrcrpm: p.skipsrcrpm.clone(),
                source,
                project_base_path: (!r.project_base_path.is_empty())
                    .then(|| r.project_base_path.clone()),
            },
        );
    }
    (out, sub_to_main)
}
