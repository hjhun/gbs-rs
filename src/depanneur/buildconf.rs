//! Port of `Build::read_config` and `Build::read_config_dist`: reads an
//! OBS-style build configuration (`Preinstall:`, `Substitute:`, `Macros:` ...).
use super::rpmspec::{parse, Source, SpecConfig, XEntry, STD_MACROS};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A parsed build configuration (the hash `read_config` returns).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildConfig {
    /// Macro lines handed to the spec parser, rawmacros included.
    pub macros: Vec<String>,
    /// Target architecture.
    pub arch: String,
    pub preinstall: Vec<String>,
    pub vminstall: Vec<String>,
    pub required: Vec<String>,
    pub support: Vec<String>,
    pub keep: Vec<String>,
    pub prefer: Vec<String>,
    pub ignore: Vec<String>,
    pub conflict: Vec<String>,
    pub runscripts: Vec<String>,
    pub constraint: Vec<String>,
    pub expandflags: Vec<String>,
    pub buildflags: Vec<String>,
    pub repotype: Vec<String>,
    pub patterntype: Vec<String>,
    pub publishfilter: Vec<String>,
    /// Package name to its replacement candidates.
    pub substitute: BTreeMap<String, Vec<String>>,
    /// Same candidates as alternating name and optional `=` marker.
    pub substitute_vers: BTreeMap<String, Vec<Option<String>>>,
    pub optflags: BTreeMap<String, String>,
    pub order: BTreeSet<String>,
    pub exportfilter: BTreeMap<String, Vec<String>>,
    pub fileprovides: BTreeMap<String, Vec<String>>,
    pub rawmacros: String,
    pub release: Option<String>,
    pub singleexport: Option<String>,
    pub kind: String,
    pub binarytype: String,
    pub target: Option<String>,
    pub hostarch: Option<String>,
    pub cicntstart: Option<String>,
    pub releaseprg: Option<String>,
    pub releasesuffix: Option<String>,
    pub buildengine: Option<String>,
    pub rpmbuildstage: Option<String>,
    /// `expandflags:NAME` and `buildflags:NAME` lookups; `None` stands for `1`.
    pub flags: BTreeMap<String, Option<String>>,
}

fn unify(v: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    v.iter()
        .filter(|s| seen.insert((*s).clone()))
        .cloned()
        .collect()
}

fn set_json(s: &BTreeSet<String>) -> Value {
    Value::Object(s.iter().map(|k| (k.clone(), json!(1))).collect())
}

fn map_json<T: Clone + Into<Value>>(m: &BTreeMap<String, T>) -> Value {
    Value::Object(
        m.iter()
            .map(|(k, v)| (k.clone(), v.clone().into()))
            .collect(),
    )
}

impl BuildConfig {
    /// Builds the `preferh` helper set.
    #[must_use]
    pub fn preferh(&self) -> BTreeSet<String> {
        self.prefer.iter().cloned().collect()
    }

    /// Builds the `ignoreh` helper set (`init_helper_hashes`).
    #[must_use]
    pub fn ignoreh(&self) -> BTreeSet<String> {
        let mut h = BTreeSet::new();
        for i in &self.ignore {
            if !i.contains(':') {
                h.insert(i.clone());
                continue;
            }
            let mut parts = i.split([',', ':']);
            let s = parts.next().unwrap_or("");
            for p in parts {
                h.insert(format!("{s}:{p}"));
            }
        }
        h
    }

    /// Builds the `conflicth` helper table.
    #[must_use]
    pub fn conflicth(&self) -> BTreeMap<String, Vec<String>> {
        let mut h: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for c in &self.conflict {
            let mut parts = c.split([',', ':']).map(str::to_string);
            let s = parts.next().unwrap_or_default();
            let rest: Vec<String> = parts.collect();
            h.entry(s.clone()).or_default().extend(rest.iter().cloned());
            for r in rest {
                h.entry(r).or_default().push(s.clone());
            }
        }
        h.values_mut().for_each(|v| *v = unify(v));
        h
    }

    /// The pieces of the configuration the spec parser consults.
    #[must_use]
    pub fn spec_config(&self) -> SpecConfig {
        SpecConfig {
            macros: self.macros.clone(),
            fileprovides: self.fileprovides.keys().cloned().collect(),
            save_expanded: false,
        }
    }

    /// The configuration in the shape of the Perl hash, for parity tests.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("macros".into(), json!(self.macros));
        m.insert("arch".into(), json!(self.arch));
        for (k, v) in [
            ("preinstall", &self.preinstall),
            ("vminstall", &self.vminstall),
            ("required", &self.required),
            ("support", &self.support),
            ("keep", &self.keep),
            ("prefer", &self.prefer),
            ("ignore", &self.ignore),
            ("conflict", &self.conflict),
            ("runscripts", &self.runscripts),
            ("constraint", &self.constraint),
            ("expandflags", &self.expandflags),
            ("buildflags", &self.buildflags),
            ("repotype", &self.repotype),
            ("patterntype", &self.patterntype),
            ("publishfilter", &self.publishfilter),
            ("cbpreinstall", &Vec::new()),
            ("cbinstall", &Vec::new()),
        ] {
            m.insert(k.into(), json!(v));
        }
        m.insert("substitute".into(), map_json(&self.substitute));
        m.insert("substitute_vers".into(), map_json(&self.substitute_vers));
        m.insert("optflags".into(), map_json(&self.optflags));
        m.insert("order".into(), set_json(&self.order));
        m.insert("exportfilter".into(), map_json(&self.exportfilter));
        m.insert("fileprovides".into(), map_json(&self.fileprovides));
        m.insert("rawmacros".into(), json!(self.rawmacros));
        m.insert("release".into(), json!(self.release));
        m.insert("singleexport".into(), json!(self.singleexport));
        m.insert("type".into(), json!(self.kind));
        m.insert("binarytype".into(), json!(self.binarytype));
        for (k, v) in [
            ("target", &self.target),
            ("hostarch", &self.hostarch),
            ("cicntstart", &self.cicntstart),
            ("releaseprg", &self.releaseprg),
            ("releasesuffix", &self.releasesuffix),
            ("buildengine", &self.buildengine),
            ("rpmbuildstage", &self.rpmbuildstage),
        ] {
            if v.is_some() {
                m.insert(k.into(), json!(v));
            }
        }
        m.insert("preferh".into(), set_json(&self.preferh()));
        m.insert("ignoreh".into(), set_json(&self.ignoreh()));
        m.insert("conflicth".into(), map_json(&self.conflicth()));
        for (k, v) in &self.flags {
            m.insert(k.clone(), v.as_ref().map_or(json!(1), |s| json!(s)));
        }
        Value::Object(m)
    }
}

fn is_macros_start(l: &str) -> bool {
    l.trim().eq_ignore_ascii_case("macros:")
}

fn is_macros_end(l: &str) -> bool {
    l.trim().eq_ignore_ascii_case(":macros")
}

/// Joins each `Macros:` ... `:Macros` block into one verbatim entry.
fn blob_lines(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut it = lines.into_iter();
    while let Some(l) = it.next() {
        let start = is_macros_start(&l);
        out.push(l);
        if !start {
            continue;
        }
        let mut blob = String::from("macros:\n");
        for l in it.by_ref() {
            if is_macros_end(&l) {
                break;
            }
            blob.push_str(&l);
            blob.push('\n');
        }
        *out.last_mut().expect("pushed") = blob;
    }
    out
}

fn edit_list(list: &mut Vec<String>, items: &[String]) {
    for i in items {
        if i == "!*" {
            list.clear();
        } else if i.starts_with('!') {
            list.retain(|e| format!("!{e}") != *i);
        } else {
            list.push(i.clone());
        }
    }
}

fn edit_table(table: &mut BTreeMap<String, Vec<String>>, items: &[String]) {
    let Some(first) = items.first() else { return };
    if first == "!*" {
        table.clear();
    } else if let Some(k) = first.strip_prefix('!') {
        table.remove(k);
    } else {
        table.insert(first.clone(), items[1..].to_vec());
    }
}

/// `Build::read_config` over already-read configuration lines.
#[must_use]
pub fn read_config_lines(arch: &str, hostarch: &str, lines: Vec<String>) -> BuildConfig {
    let mut macros: Vec<String> = format!("\n{STD_MACROS}\n")
        .split('\n')
        .map(str::to_string)
        .collect();
    while macros.last().is_some_and(String::is_empty) {
        macros.pop();
    }
    macros.push(format!("%define _target_cpu {arch}"));
    macros.push("%define _target_os linux".into());
    macros.push(format!("%define hostarch {hostarch}"));
    let mut cfg = BuildConfig {
        arch: arch.into(),
        release: Some("<CI_CNT>.<B_CNT>".into()),
        singleexport: Some(String::new()),
        ..BuildConfig::default()
    };
    let mut x: Vec<XEntry> = Vec::new();
    let spec_cfg = SpecConfig {
        macros: macros.clone(),
        fileprovides: Default::default(),
        save_expanded: true,
    };
    let _ = parse(&spec_cfg, Source::Lines(blob_lines(lines)), Some(&mut x));
    for entry in x {
        let l = match entry {
            XEntry::Line(s) => s,
            XEntry::Pair(_, Some(s)) => s,
            XEntry::Pair(_, None) => continue,
        };
        let words: Vec<String> = l.split_whitespace().map(str::to_string).collect();
        let Some(first) = words.first() else { continue };
        let l0 = first.to_lowercase();
        let rest = &words[1..];
        let first_rest = rest.first().cloned();
        match l0.as_str() {
            "macros:" => {
                let body = l.split_once('\n').map_or("", |(_, b)| b);
                match body.strip_prefix("!\n") {
                    Some(raw) => cfg.rawmacros = raw.to_string(),
                    None => cfg.rawmacros.push_str(body),
                }
            }
            "preinstall:" => edit_list(&mut cfg.preinstall, rest),
            "vminstall:" => edit_list(&mut cfg.vminstall, rest),
            "required:" => edit_list(&mut cfg.required, rest),
            "support:" => edit_list(&mut cfg.support, rest),
            "keep:" => edit_list(&mut cfg.keep, rest),
            "prefer:" => edit_list(&mut cfg.prefer, rest),
            "ignore:" => edit_list(&mut cfg.ignore, rest),
            "conflict:" => edit_list(&mut cfg.conflict, rest),
            "runscripts:" => edit_list(&mut cfg.runscripts, rest),
            "expandflags:" => edit_list(&mut cfg.expandflags, rest),
            "buildflags:" => edit_list(&mut cfg.buildflags, rest),
            "substitute:" => edit_table(&mut cfg.substitute, rest),
            "fileprovides:" => edit_table(&mut cfg.fileprovides, rest),
            "exportfilter:" => {
                if let Some(k) = rest.first() {
                    cfg.exportfilter.insert(k.clone(), rest[1..].to_vec());
                }
            }
            "publishfilter:" => cfg.publishfilter = rest.to_vec(),
            "optflags:" => {
                if let Some(k) = rest.first() {
                    cfg.optflags.insert(k.clone(), rest[1..].join(" "));
                }
            }
            "order:" => {
                for i in rest {
                    if i == "!*" {
                        cfg.order.clear();
                    } else if let Some(k) = i.strip_prefix('!') {
                        cfg.order.remove(k);
                    } else {
                        cfg.order.insert(i.clone());
                    }
                }
            }
            "repotype:" => cfg.repotype = rest.to_vec(),
            "type:" => cfg.kind = first_rest.unwrap_or_default(),
            "buildengine:" => cfg.buildengine = first_rest,
            "binarytype:" => cfg.binarytype = first_rest.unwrap_or_default(),
            "patterntype:" => cfg.patterntype = rest.to_vec(),
            "release:" => cfg.release = first_rest,
            "cicntstart:" => cfg.cicntstart = first_rest,
            "releaseprg:" => cfg.releaseprg = first_rest,
            "releasesuffix:" => cfg.releasesuffix = Some(rest.join(" ")),
            "changetarget:" | "target:" => {
                let t = rest.join(" ");
                if !t.is_empty() && t != "0" {
                    macros.push(format!(
                        "%define _target_cpu {}",
                        t.split('-').next().unwrap_or("")
                    ));
                }
                cfg.target = Some(t);
            }
            "hostarch:" => cfg.hostarch = Some(rest.join(" ")),
            "constraint:" => {
                let c = rest.join(" ");
                if c == "!*" {
                    cfg.constraint.clear();
                } else {
                    cfg.constraint.push(c);
                }
            }
            "rpmbuildstage:" => cfg.rpmbuildstage = first_rest,
            "copylinkedpackages:" => {}
            "singleexport:" => cfg.singleexport = first_rest,
            k if !k.starts_with('#') && !k.starts_with('%') => {
                eprintln!("unknown keyword in config: {k}");
            }
            _ => {}
        }
    }
    cfg.preinstall = unify(&cfg.preinstall);
    cfg.vminstall = unify(&cfg.vminstall);
    cfg.required = unify(&cfg.required);
    cfg.support = unify(&cfg.support);
    cfg.keep = unify(&cfg.keep);
    cfg.runscripts = unify(&cfg.runscripts);
    cfg.repotype = unify(&cfg.repotype);
    cfg.patterntype = unify(&cfg.patterntype);
    let names: Vec<String> = cfg.substitute.keys().cloned().collect();
    for k in names {
        let u = unify(&cfg.substitute[&k]);
        let vers = u
            .iter()
            .flat_map(|e| match e.strip_suffix('=') {
                Some(p) => [Some(p.to_string()), Some("=".to_string())],
                None => [Some(e.clone()), None],
            })
            .collect();
        cfg.substitute_vers.insert(k.clone(), vers);
        cfg.substitute.insert(
            k,
            u.iter()
                .map(|e| e.strip_suffix('=').unwrap_or(e).to_string())
                .collect(),
        );
    }
    if cfg.kind.is_empty() || cfg.kind == "0" {
        let has = |p: &str| cfg.preinstall.iter().any(|e| e == p);
        cfg.kind = if has("rpm") {
            "spec"
        } else if has("debianutils") {
            "dsc"
        } else if has("pacman") {
            "arch"
        } else {
            "UNDEFINED"
        }
        .into();
    }
    if cfg.binarytype.is_empty() || cfg.binarytype == "0" {
        cfg.binarytype = match cfg.kind.as_str() {
            "spec" | "kiwi" => "rpm",
            "dsc" | "collax" | "livebuild" => "deb",
            "arch" => "arch",
            _ => "UNDEFINED",
        }
        .into();
    }
    append_rawmacros(&mut macros, &cfg.rawmacros);
    for (list, prefix) in [
        (&cfg.expandflags, "expandflags"),
        (&cfg.buildflags, "buildflags"),
    ] {
        for f in list {
            match f.split_once(':').filter(|(k, _)| !k.is_empty()) {
                Some((k, v)) => cfg
                    .flags
                    .insert(format!("{prefix}:{k}"), Some(v.to_string())),
                None => cfg.flags.insert(format!("{prefix}:{f}"), None),
            };
        }
    }
    cfg.macros = macros;
    cfg
}

/// Adds the `Macros:` blocks to the macro list, joining `\\` continuations.
fn append_rawmacros(macros: &mut Vec<String>, raw: &str) {
    if raw.is_empty() {
        return;
    }
    let mut parts: Vec<&str> = raw.split('\n').collect();
    while parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    for rm in parts {
        if macros.last().is_some_and(|m| m.ends_with('\\')) {
            macros.push(if rm.ends_with('\\') { "...\\" } else { "..." }.into());
        } else if let Some(def) = rm.strip_prefix('%') {
            macros.push(format!("%define {def}"));
        } else {
            macros.push(rm.into());
        }
    }
}

/// `Build::read_config` for a file; `None` if it cannot be opened.
#[must_use]
pub fn read_config_file(arch: &str, hostarch: &str, path: &Path) -> Option<BuildConfig> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let lines = text
        .split_inclusive('\n')
        .map(|l| l.strip_suffix('\n').unwrap_or(l).to_string())
        .collect();
    Some(read_config_lines(arch, hostarch, lines))
}

/// `Build::read_config_dist`: finds the configuration for `dist` in `configdir`.
///
/// # Errors
/// Fails with the message the Perl code dies with.
pub fn read_config_dist(
    dist: Option<&str>,
    archpath: Option<&str>,
    configdir: Option<&str>,
    hostarch: &str,
) -> Result<BuildConfig, String> {
    let arch = archpath.map_or("noarch", |a| a.split(':').next().unwrap_or(""));
    let arch = if arch.is_empty() { "noarch" } else { arch };
    let dist = dist.ok_or("Please specify a distribution!\n")?;
    let path: PathBuf = if dist.contains('/') {
        PathBuf::from(dist)
    } else {
        let dir = configdir.unwrap_or(".");
        let canon = |d: &str| {
            let d = d.split('-').next().unwrap_or("");
            if d.starts_with(|c: char| c.is_ascii_digit()) {
                format!("{dir}/sl{d}.conf")
            } else {
                format!("{dir}/{d}.conf")
            }
        };
        let mut p = canon(dist);
        if !Path::new(&p).exists() {
            p = canon(p.rsplit('/').next().unwrap_or(""));
            p = p.replace(".conf.conf", ".conf");
        }
        if !Path::new(&p).exists() {
            if dist != "default" {
                eprintln!("{dist}.conf not found, using default.conf");
            }
            p = format!("{dir}/default.conf");
        }
        PathBuf::from(p)
    };
    if !path.exists() {
        return Err(format!("{}: No such file or directory\n", path.display()));
    }
    read_config_file(arch, hostarch, &path)
        .ok_or_else(|| format!("{}: parse error\n", path.display()))
}
