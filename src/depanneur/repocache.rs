//! Port of depanneur's `refresh_repo`: reads the merged `.repo.cache`
//! text and builds the package table the dependency expansion works on.
use super::depsolve::Repo;
use super::rpmver::verscmp;
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Inputs `refresh_repo` takes from depanneur's globals and the config.
pub struct RefreshOptions<'a> {
    /// Architectures of the build, most specific first.
    pub archs: &'a [String],
    /// `ExportFilter:` table of the configuration.
    pub exportfilter: &'a BTreeMap<String, Vec<String>>,
    /// The configuration has `FileProvides:` entries.
    pub dofileprovides: bool,
    /// `--use-higher-deps`.
    pub use_higher_deps: bool,
}

fn re_tag() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([FPRrI]):(.*?)-\d+/\d+/\d+: (.*)$").expect("static regex"))
}

/// Tokens of a provides/requires list without versions, file paths and rpmlib.
fn names_only(list: &str, dofileprovides: bool) -> Vec<String> {
    let mut s: std::collections::VecDeque<&str> = list.split_whitespace().collect();
    let mut out = Vec::new();
    while let Some(tok) = s.pop_front() {
        if !dofileprovides && tok.starts_with('/') {
            continue;
        }
        if tok.starts_with("rpmlib(") {
            s.pop_front();
            s.pop_front();
            continue;
        }
        out.push(tok.to_string());
        if s.front().is_some_and(|n| n.starts_with(['<', '=', '>'])) {
            s.pop_front();
            s.pop_front();
        }
    }
    out
}

/// Builds the repository table from `.repo.cache` text.
///
/// # Errors
/// Fails on a file record whose name has no architecture, like the original.
pub fn refresh_repo(cache: &str, o: &RefreshOptions) -> Result<Repo, String> {
    type Texts = HashMap<String, String>;
    let (mut fnm, mut prov, mut req, mut rec): (Texts, Texts, Texts, Texts) = Default::default();
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut packs: HashMap<String, String> = HashMap::new();
    let mut packs_arch: HashMap<String, Vec<String>> = HashMap::new();
    let mut packs_done: HashMap<String, String> = HashMap::new();
    let filters: Vec<(Regex, &Vec<String>)> = o
        .exportfilter
        .iter()
        .filter_map(|(k, v)| Regex::new(k).ok().map(|r| (r, v)))
        .collect();
    let (mut pkg_f, mut pkg_p, mut pkg_r): (Option<String>, Option<String>, Option<String>) =
        (None, None, None);
    for line in cache.lines() {
        if line == "D:" {
            packs_done = ids.clone();
            continue;
        }
        let Some(c) = re_tag().captures(line) else {
            continue;
        };
        let (kind, key, val) = (&c[1], c[2].to_string(), c[3].to_string());
        match kind {
            "F" => {
                let pkgname = val.rsplit('/').next().unwrap_or("").to_string();
                pkg_f = Some(val.clone());
                if fnm.contains_key(&key) {
                    continue;
                }
                fnm.insert(key.clone(), val);
                let (basename, arch) = key
                    .rsplit_once('.')
                    .filter(|(_, a)| !a.is_empty())
                    .ok_or_else(|| format!("bad package key {key}"))?;
                packs_arch
                    .entry(arch.to_string())
                    .or_default()
                    .push(basename.to_string());
                for (re, targets) in &filters {
                    if !re.is_match(&pkgname) {
                        continue;
                    }
                    for t in targets.iter() {
                        if t == "." || !o.archs.contains(t) {
                            continue;
                        }
                        packs.insert(basename.to_string(), format!("{basename}.{arch}"));
                    }
                }
            }
            "P" => {
                pkg_p = Some(val.clone());
                prov.entry(key).or_insert(val);
            }
            "R" => {
                pkg_r = Some(val.clone());
                req.entry(key).or_insert(val);
            }
            "r" => {
                rec.entry(key).or_insert(val);
            }
            _ => {
                let take = o.use_higher_deps || !packs_done.contains_key(&key);
                if take
                    && ids.contains_key(&key)
                    && pkg_f.is_some()
                    && pkg_p.is_some()
                    && pkg_r.is_some()
                {
                    if verscmp(&ids[&key], &val, false) < 0 {
                        ids.insert(key.clone(), val);
                        fnm.insert(key.clone(), pkg_f.clone().unwrap_or_default());
                        prov.insert(key.clone(), pkg_p.clone().unwrap_or_default());
                        req.insert(key, pkg_r.clone().unwrap_or_default());
                    }
                } else {
                    if ids.contains_key(&key) {
                        continue;
                    }
                    ids.insert(key, val);
                }
                (pkg_f, pkg_p, pkg_r) = (None, None, None);
            }
        }
    }
    for arch in o.archs {
        for n in packs_arch.get(arch).into_iter().flatten() {
            packs
                .entry(n.clone())
                .or_insert_with(|| format!("{n}.{arch}"));
        }
    }
    let mut repo = Repo::default();
    for (pack, full) in &packs {
        let get = |m: &Texts| names_only(m.get(full).map_or("", String::as_str), o.dofileprovides);
        repo.provides.insert(pack.clone(), get(&prov));
        repo.requires.insert(pack.clone(), get(&req));
        repo.recommends.insert(pack.clone(), get(&rec));
    }
    Ok(repo)
}
