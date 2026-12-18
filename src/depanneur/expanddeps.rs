//! Port of `expanddeps` (OBS build): reads the merged repository cache
//! text and prints the package list `init_buildsystem --rpmlist` takes.
//!
//! Only plain rpm builds of one spec file are handled; everything else
//! (defines, `--vm`, --useusedforbuild, kiwi, preinstall expansion, ...)
//! is the caller's reason to run the original.
use super::buildconf::BuildConfig;
use super::depsolve::{Repo, Solver};
use super::rpmspec::{parse, Source};
use super::rpmver::verscmp;
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

/// Inputs of one expansion.
pub struct Options<'a> {
    pub cfg: &'a BuildConfig,
    /// `--archpath` split at `:` (without the appended `noarch`).
    pub archs: &'a [String],
    pub dist: &'a str,
    pub spec: &'a Path,
    pub use_higher_deps: bool,
}

fn re_tag() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([FPRCOrsI]):(.*?)-\d+/\d+/\d+: (.*)$").expect("static regex"))
}

fn re_paren() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r" \((.*)\)").expect("static regex"))
}

fn re_dbl() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(<|>)(<|>)").expect("static regex"))
}

/// Splits a dependency text into entries, joining `name op version` triples.
fn entries(text: &str, dofileprovides: bool, skip_rpmlib: bool) -> Vec<String> {
    let mut s: std::collections::VecDeque<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    while let Some(tok) = s.pop_front() {
        if !dofileprovides && tok.starts_with('/') {
            continue;
        }
        if skip_rpmlib && tok.starts_with("rpmlib(") {
            s.pop_front();
            s.pop_front();
            continue;
        }
        let mut cur = tok.to_string();
        while s
            .front()
            .is_some_and(|n| n.starts_with(['(', '<', '=', '>', '|']))
        {
            let op = s.pop_front().unwrap_or("");
            let ver = s.pop_front().unwrap_or("");
            cur.push_str(&format!(" {op} {ver}"));
            cur = re_paren().replace(&cur, " $1").into_owned();
            cur = re_dbl().replace(&cur, "$2").into_owned();
        }
        out.push(cur);
    }
    out
}

/// The record fields seen since the last `I:` line.
#[derive(Default)]
struct Pending {
    f: Option<String>,
    p: Option<String>,
    r: Option<String>,
    c: Option<String>,
    o: Option<String>,
    rc: Option<String>,
    s: Option<String>,
}

#[derive(Default)]
struct Texts {
    fnm: HashMap<String, String>,
    prov: HashMap<String, String>,
    req: HashMap<String, String>,
    con: HashMap<String, String>,
    obs: HashMap<String, String>,
    rec: HashMap<String, String>,
    sup: HashMap<String, String>,
}

/// Prints the package list for the build of `o.spec`.
///
/// # Errors
/// The "expansion error" lines of the original.
pub fn run(cache: &str, o: &Options) -> Result<String, Vec<String>> {
    let cfg = o.cfg;
    let mut archs: Vec<String> = o.archs.to_vec();
    if !archs.iter().any(|a| a == "noarch") {
        archs.push("noarch".into());
    }
    let dofileprovides = !cfg.fileprovides.is_empty();
    let filters: Vec<(Regex, &Vec<String>)> = cfg
        .exportfilter
        .iter()
        .filter_map(|(k, v)| Regex::new(k).ok().map(|r| (r, v)))
        .collect();

    let mut t = Texts::default();
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut packs: BTreeMap<String, String> = BTreeMap::new();
    let mut packs_arch: HashMap<String, Vec<String>> = HashMap::new();
    let mut packs_done: HashSet<String> = HashSet::new();
    let mut cur = Pending::default();
    for line in cache.lines() {
        if line == "D:" {
            packs_done = ids.keys().cloned().collect();
            continue;
        }
        let Some(c) = re_tag().captures(line) else {
            continue;
        };
        let (kind, key, val) = (&c[1], c[2].to_string(), c[3].to_string());
        match kind {
            "F" => {
                let pkgname = val.rsplit('/').next().unwrap_or("").to_string();
                cur.f = Some(val.clone());
                if t.fnm.contains_key(&key) {
                    continue;
                }
                t.fnm.insert(key.clone(), val);
                let Some((base, arch)) = key.rsplit_once('.') else {
                    continue;
                };
                packs_arch
                    .entry(arch.to_string())
                    .or_default()
                    .push(base.to_string());
                for (re, targets) in &filters {
                    if !re.is_match(&pkgname) {
                        continue;
                    }
                    for a in targets.iter() {
                        if a == "." || !archs.contains(a) {
                            continue;
                        }
                        packs.insert(base.to_string(), format!("{base}.{arch}"));
                    }
                }
            }
            "P" => {
                cur.p = Some(val.clone());
                t.prov.entry(key).or_insert(val);
            }
            "R" => {
                cur.r = Some(val.clone());
                t.req.entry(key).or_insert(val);
            }
            "C" => {
                cur.c = Some(val.clone());
                t.con.entry(key).or_insert(val);
            }
            "O" => {
                cur.o = Some(val.clone());
                t.obs.entry(key).or_insert(val);
            }
            "r" => cur.rc = Some(val),
            "s" => cur.s = Some(val),
            _ => {
                if !o.use_higher_deps && packs_done.contains(&key) {
                    cur = Pending::default();
                    continue;
                }
                let newer = !ids.contains_key(&key) || verscmp(&ids[&key], &val, false) < 0;
                if newer && cur.f.is_some() && cur.p.is_some() {
                    let (basename, arch) = key
                        .rsplit_once('.')
                        .map(|(b, a)| (b.to_string(), a.to_string()))
                        .ok_or_else(|| vec![format!("bad package key {key}")])?;
                    packs_arch.entry(arch).or_default().push(basename);
                    ids.insert(key.clone(), val);
                    t.fnm.insert(key.clone(), cur.f.take().unwrap_or_default());
                    t.prov.insert(key.clone(), cur.p.take().unwrap_or_default());
                    for m in [&mut t.req, &mut t.con, &mut t.obs, &mut t.rec, &mut t.sup] {
                        m.remove(&key);
                    }
                    for (m, v) in [
                        (&mut t.req, cur.r.take()),
                        (&mut t.con, cur.c.take()),
                        (&mut t.obs, cur.o.take()),
                        (&mut t.rec, cur.rc.take()),
                        (&mut t.sup, cur.s.take()),
                    ] {
                        if let Some(v) = v {
                            m.insert(key.clone(), v);
                        }
                    }
                } else {
                    ids.entry(key).or_insert(val);
                }
                cur = Pending::default();
            }
        }
    }
    for arch in &archs {
        for n in packs_arch.get(arch).into_iter().flatten() {
            packs
                .entry(n.clone())
                .or_insert_with(|| format!("{n}.{arch}"));
        }
    }

    let mut repo = Repo::default();
    for (pack, full) in &packs {
        let get = |m: &HashMap<String, String>, rpmlib: bool| {
            entries(
                m.get(full).map_or("", String::as_str),
                dofileprovides,
                rpmlib,
            )
        };
        repo.provides.insert(pack.clone(), get(&t.prov, true));
        repo.requires.insert(pack.clone(), get(&t.req, true));
        repo.pkgconflicts.insert(pack.clone(), get(&t.con, false));
        repo.pkgobsoletes.insert(pack.clone(), get(&t.obs, false));
        repo.recommends.insert(pack.clone(), get(&t.rec, true));
        repo.supplements.insert(pack.clone(), get(&t.sup, true));
    }
    repo.index(&cfg.fileprovides);

    let spec_cfg = cfg.spec_config();
    let d = parse(&spec_cfg, Source::File(o.spec), None);
    if let Some(e) = d.error {
        return Err(vec![e]);
    }
    let mut extra: Vec<String> = d.deps.clone();
    let mut packdeps: Vec<String> = Vec::new();
    if !d.prereqs.is_empty() {
        let have: HashSet<&String> = d.deps.iter().chain(&d.subpacks).collect();
        packdeps.extend(
            d.prereqs
                .iter()
                .filter(|p| !have.contains(p) && !p.starts_with('%'))
                .cloned(),
        );
    }
    packdeps.append(&mut extra);
    let mut solver = Solver::new(cfg, repo);
    let mut bdeps = solver.get_build(&d.subpacks, &packdeps)?;
    for p in &cfg.preinstall {
        if !bdeps.contains(p) {
            bdeps.push(p.clone());
        }
    }
    let mut out = String::new();
    for p in &bdeps {
        let full = packs.get(p).cloned().unwrap_or_default();
        out.push_str(&format!(
            "{p} {}\n",
            t.fnm.get(&full).map_or("", String::as_str)
        ));
        if let Some(id) = ids.get(&full) {
            out.push_str(&format!("rpmid: {p}:{id}\n"));
        }
    }
    out.push_str(&format!("preinstall: {}\n", cfg.preinstall.join(" ")));
    out.push_str(&format!("vminstall: {}\n", cfg.vminstall.join(" ")));
    out.push_str(&format!("runscripts: {}\n", cfg.runscripts.join(" ")));
    out.push_str(&format!("dist: {}\n", o.dist));
    Ok(out)
}
