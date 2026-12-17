//! Port of `Build::Rpm::parse`: the lightweight spec reader the OBS build
//! tools use to learn names, build dependencies and sub-packages. The same
//! routine also interprets the build configuration files, so its macro and
//! `%if` handling must match the Perl original line for line.
use super::rpmexpr::{expr, is_space};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

/// Macros every parse starts with (`$std_macros` in Build.pm).
pub const STD_MACROS: &str = "%define nil
%define ix86 i386 i486 i586 i686 athlon
%define arm armv4l armv5l armv6l armv7l armv4b armv5l armv5b armv5el armv5eb armv5tel armv5teb armv6hl armv6el armv6eb armv7el armv7eb armv7hl armv7nhl armv8el
%define arml armv4l armv5l armv6l armv7l armv5tel armv5el armv6el armv6hl armv7el armv7hl armv7nhl armv8el
%define armb armv4b armv5b armv5teb armv5eb armv6eb armv7eb
%define sparc sparc sparcv8 sparcv9 sparcv9v sparc64 sparc64v";

/// The parts of the build configuration `parse` reads.
#[derive(Debug, Clone, Default)]
pub struct SpecConfig {
    /// Macro definition lines processed before the spec text.
    pub macros: Vec<String>,
    /// Keys of the `fileprovides` table.
    pub fileprovides: HashSet<String>,
    /// Keep the macro-expanded text of every line in the extra output.
    pub save_expanded: bool,
}

impl SpecConfig {
    /// Macros for a target `arch` on `hostarch`, as `Build::read_config` starts them.
    #[must_use]
    pub fn basic(arch: &str, hostarch: &str) -> Self {
        let mut macros: Vec<String> = STD_MACROS.lines().map(str::to_string).collect();
        macros.push(format!("%define _target_cpu {arch}"));
        macros.push("%define _target_os linux".into());
        macros.push(format!("%define hostarch {hostarch}"));
        Self {
            macros,
            ..Self::default()
        }
    }
}

/// One entry of the optional line-by-line output.
#[derive(Debug, Clone, PartialEq)]
pub enum XEntry {
    /// Original line, nothing recorded.
    Line(String),
    /// Original line and its expanded form; `None` marks an unused line.
    Pair(String, Option<String>),
}

impl XEntry {
    fn orig(&self) -> String {
        match self {
            XEntry::Line(s) | XEntry::Pair(s, _) => s.clone(),
        }
    }
}

/// Result of `parse` (the hash `Build::Rpm::parse` returns).
#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    /// Lower-cased tags: name, version, release, disttag, source*, patch*, url.
    pub fields: BTreeMap<String, String>,
    /// Main package name followed by sub-packages.
    pub subpacks: Vec<String>,
    /// `ExclusiveArch` values.
    pub exclarch: Option<Vec<String>>,
    /// `ExcludeArch` values.
    pub badarch: Option<Vec<String>>,
    /// Build dependencies; entries starting with `-` are ignores.
    pub deps: Vec<String>,
    /// `Requires(pre)` style dependencies, if any.
    pub prereqs: Vec<String>,
    /// The dependency set depends on the build configuration.
    pub configdependent: bool,
    /// Value of the `skipsrcrpm` macro.
    pub skipsrcrpm: Option<String>,
    /// A sub-package carries a different `Version`.
    pub multiversion: bool,
    /// Set when the file could not be opened.
    pub error: Option<String>,
}

/// Where the spec text comes from.
pub enum Source<'a> {
    /// A spec file on disk.
    File(&'a std::path::Path),
    /// Already split lines.
    Lines(Vec<String>),
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).expect("static regex"))
        }
    };
}

re!(
    re_macro,
    r"^([^\n]*?)%(\{([^\}]+)\}|[\?\!]*[0-9a-zA-Z_]+|%|\*\*?|#|\()([^\n]*?)\n?$"
);
re!(re_nfb, r"^#\s*neededforbuild\s*(\S[^\n]*)$");
re!(re_buildcomment, r"(?i)^#!Build(?:Ignore|Conflicts)\s*:");
re!(
    re_define,
    r"^\s*([0-9a-zA-Z_]+)(?:\(([^\)]*)\))?\s*([^\n]*?)\n?$"
);
re!(re_else, r"^\s*%else\b");
re!(re_endif, r"^\s*%endif\b");
re!(re_if_any, r"^\s*%if");
re!(
    re_dep_tag,
    r"(?i)^(BuildRequires|BuildPrereq|BuildConflicts|#!BuildIgnore|#!BuildConflicts)\s*:\s*(\S[^\n]*)$"
);
re!(
    re_prereq,
    r"(?i)^(?:Requires\(pre\)|Requires\(post\)|PreReq)\s*:\s*(\S[^\n]*)$"
);
re!(
    re_deplist,
    r"([^\s\[,]+)(\s+[<=>]+\s+[^\s\[,]+)?(\s+\[[^\]]+\])?[\s,]*"
);
re!(
    re_main_tag,
    r"(?i)^(Name|Version|Disttag|Release)\s*:\s*(\S+)"
);
re!(re_src_tag, r"(?i)^(Source\d*|Patch\d*|Url)\s*:\s*(\S+)");
re!(re_exclusive, r"(?i)^ExclusiveArch\s*:\s*([^\n]*)");
re!(re_exclude, r"(?i)^ExcludeArch\s*:\s*([^\n]*)");
re!(re_version, r"(?i)^Version\s*:\s*(\S+)");
re!(re_package, r"^\s*%package\s+(-n\s+)?(\S+)");
re!(
    re_section,
    r"^\s*%(prep|build|install|check|clean|preun|postun|pretrans|posttrans|pre|post|files|changelog|description|triggerpostun|triggerun|triggerin|trigger|verifyscript)"
);
re!(
    re_ifarch,
    r"^\s*%(ifarch|ifnarch|ifhostarch|ifnhostarch|ifos|ifnos)([^\n]*)$"
);
re!(re_if, r"^\s*%if([^\n]*)$");

/// `split(' ', $s)`.
fn awk_split(s: &str) -> Vec<String> {
    s.split(is_space)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Typed args of one `getopt` string: option char to "takes an argument".
fn getopt_table(getopt: &str) -> HashMap<char, bool> {
    let c: Vec<char> = getopt.chars().collect();
    let mut m = HashMap::new();
    let mut i = 0;
    while i < c.len() {
        let k = c[i];
        i += 1;
        let mut colons = false;
        while i < c.len() && c[i] == ':' {
            colons = true;
            i += 1;
        }
        m.insert(k, colons);
    }
    m
}

fn grabargs(macname: &str, getopt: Option<&str>, mut args: Vec<String>) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("0".to_string(), macname.to_string());
    m.insert("**".to_string(), args.join(" "));
    let go = getopt.map(getopt_table).unwrap_or_default();
    while args.first().is_some_and(|a| a.starts_with('-')) {
        args[0].remove(0);
        let o = args.remove(0);
        if o == "-" {
            break;
        }
        let mut o: &str = &o;
        while let Some(c) = o.chars().next() {
            let rest = &o[c.len_utf8()..];
            if go.get(&c).copied().unwrap_or(false) {
                let mut arg = rest.to_string();
                if arg.is_empty() && !args.is_empty() {
                    arg = args.remove(0);
                }
                m.insert(format!("-{c}"), format!("-{c} {arg}"));
                m.insert(format!("-{c}*"), arg);
                break;
            }
            m.insert(format!("-{c}"), format!("-{c}"));
            o = rest;
        }
    }
    m.insert("#".into(), args.len().to_string());
    for (i, a) in args.iter().enumerate() {
        m.insert((i + 1).to_string(), a.clone());
    }
    m.insert("*".into(), args.join(" "));
    m
}

fn adaptmacros(
    macros: &mut HashMap<String, String>,
    old: &HashMap<String, String>,
    new: HashMap<String, String>,
) -> HashMap<String, String> {
    for k in old.keys() {
        macros.remove(k);
    }
    for (k, v) in &new {
        macros.insert(k.clone(), v.clone());
    }
    new
}

/// Third element of an expand-stack frame.
enum Frame {
    /// Pending `%expand`: the result is expanded once more.
    Expand,
    /// Plain continuation of the enclosing line.
    Resume,
    /// Restore these option macros when the macro body is done.
    Opts(HashMap<String, String>),
}

/// Mutable parser state shared by the expansion and the line handlers.
#[derive(Default)]
struct State {
    macros: HashMap<String, String>,
    macros_args: HashMap<String, String>,
}

/// Expands macros in `line`; mirrors the `reexpand:` loop of the original.
fn expand_line(st: &mut State, mut line: String) -> String {
    let mut expandedline = String::new();
    let mut stack: Vec<(String, String, Frame)> = Vec::new();
    let mut optmacros: HashMap<String, String> = HashMap::new();
    let mut tries = 0;
    loop {
        while let Some(c) = re_macro().captures(&line) {
            tries += 1;
            if tries > 1001 {
                line = "MACRO".into();
                break;
            }
            expandedline.push_str(&c[1]);
            let g3 = c.get(3).map(|m| m.as_str().to_string());
            let mut macname = g3.clone().unwrap_or_else(|| c[2].to_string());
            let mut macorig = c[2].to_string();
            line = c[4].to_string();
            let mut macdata: Option<String> = None;
            let mut macalt: Option<String> = None;
            if g3.is_some() {
                if macname.contains('{') {
                    while macname.matches('{').count() > macname.matches('}').count() {
                        let Some(p) = line.find('}') else { break };
                        let (a, b) = (line[..p].to_string(), line[p + 1..].to_string());
                        macname = format!("{macname}}}{a}");
                        macorig = format!("{macorig}{a}}}");
                        line = b;
                    }
                }
                macdata = Some(String::new());
                let split = macname
                    .char_indices()
                    .find(|(_, ch)| is_space(*ch) || *ch == ':');
                if let Some((p, sep)) = split.filter(|(p, _)| *p > 0) {
                    let (name, rest) = (macname[..p].to_string(), macname[p + 1..].to_string());
                    if sep == ':' {
                        macalt = Some(rest);
                    } else {
                        macdata = Some(rest);
                    }
                    macname = name;
                }
            }
            let mactest: i32 = if macname.starts_with("!?") || macname.starts_with("?!") {
                -1
            } else if macname.starts_with('?') {
                1
            } else {
                0
            };
            macname = macname.trim_start_matches(['!', '?']).to_string();
            match macname.as_str() {
                "%" => {
                    expandedline.push('%');
                    continue;
                }
                "(" => {
                    line = "MACRO".into();
                    break;
                }
                "define" | "global" => {
                    if let Some(d) = re_define().captures(&line) {
                        let name = d[1].to_string();
                        match d.get(2) {
                            Some(a) => st.macros_args.insert(name.clone(), a.as_str().to_string()),
                            None => st.macros_args.remove(&name),
                        };
                        st.macros.insert(name, d[3].to_string());
                    }
                    line.clear();
                    break;
                }
                "defined" | "with" | "undefined" | "without" | "bcond_with" | "bcond_without" => {
                    let args = if macorig.starts_with('{') && macorig.ends_with('}') {
                        let mut a = awk_split(&macorig[1..macorig.len() - 1]);
                        if !a.is_empty() {
                            a.remove(0);
                        }
                        a
                    } else {
                        let a = awk_split(&line);
                        line.clear();
                        a
                    };
                    let Some(first) = args.first() else { continue };
                    if macname == "bcond_with" {
                        if st.macros.contains_key(&format!("_with_{first}")) {
                            st.macros.insert(format!("with_{first}"), "1".into());
                        }
                        continue;
                    }
                    if macname == "bcond_without" {
                        if !st.macros.contains_key(&format!("_without_{first}")) {
                            st.macros.insert(format!("with_{first}"), "1".into());
                        }
                        continue;
                    }
                    let key = if macname == "with" || macname == "without" {
                        format!("with_{first}")
                    } else {
                        first.clone()
                    };
                    let neg = matches!(macname.as_str(), "undefined" | "without");
                    let v = u8::from(st.macros.contains_key(&key)) ^ u8::from(neg);
                    line = format!("{v}{line}");
                }
                "expand" => {
                    let mut alt = macalt
                        .unwrap_or_else(|| st.macros.get("expand").cloned().unwrap_or_default());
                    if mactest == -1 {
                        alt.clear();
                    }
                    stack.push((
                        std::mem::take(&mut expandedline),
                        std::mem::take(&mut line),
                        Frame::Expand,
                    ));
                    line = alt;
                }
                name if st.macros.contains_key(name) => {
                    if let Some(getopt) = st.macros_args.get(name).cloned() {
                        let data = match macdata {
                            Some(d) => d,
                            None => {
                                let d = line
                                    .split('\n')
                                    .next()
                                    .unwrap_or("")
                                    .trim_start_matches(is_space)
                                    .to_string();
                                line.clear();
                                d
                            }
                        };
                        let saved = std::mem::take(&mut optmacros);
                        stack.push((
                            std::mem::take(&mut expandedline),
                            std::mem::take(&mut line),
                            Frame::Opts(saved.clone()),
                        ));
                        let new = grabargs(name, Some(&getopt), awk_split(&data));
                        optmacros = adaptmacros(&mut st.macros, &saved, new);
                        line = st.macros[name].clone();
                        continue;
                    }
                    let mut alt = macalt.unwrap_or_else(|| st.macros[name].clone());
                    if mactest == -1 {
                        alt.clear();
                    }
                    resume_or_append(&mut stack, &mut line, &mut expandedline, alt);
                }
                _ if mactest != 0 => {
                    let alt = match macalt {
                        Some(a) if mactest != 1 => a,
                        _ => String::new(),
                    };
                    resume_or_append(&mut stack, &mut line, &mut expandedline, alt);
                }
                _ => {
                    if !macname.starts_with('-') {
                        expandedline.push('%');
                        expandedline.push_str(&macorig);
                    }
                }
            }
        }
        line = format!("{expandedline}{line}");
        let Some((exp, saved_line, frame)) = stack.pop() else {
            break;
        };
        match frame {
            Frame::Expand => {
                expandedline = exp;
                if !saved_line.is_empty() {
                    stack.push((String::new(), saved_line, Frame::Resume));
                }
            }
            frame => {
                if let Frame::Opts(m) = frame {
                    optmacros = adaptmacros(&mut st.macros, &optmacros, m);
                }
                expandedline = format!("{exp}{line}");
                line = saved_line;
            }
        }
    }
    line
}

fn resume_or_append(
    stack: &mut Vec<(String, String, Frame)>,
    line: &mut String,
    expanded: &mut String,
    alt: String,
) {
    if alt.contains('%') {
        if !line.is_empty() {
            stack.push((String::new(), std::mem::take(line), Frame::Resume));
        }
        *line = alt;
    } else {
        expanded.push_str(&alt);
    }
}

fn truthy_or(v: Option<&String>, default: &str) -> String {
    match v {
        Some(s) if !s.is_empty() && s != "0" => s.clone(),
        _ => default.to_string(),
    }
}

fn mark_unused(x: &mut Option<&mut Vec<XEntry>>) {
    if let Some(last) = x.as_mut().and_then(|v| v.last_mut()) {
        *last = XEntry::Pair(last.orig(), None);
    }
}

/// Scans a dependency list the way the Perl `/g` list match does.
fn dep_triples(deps: &str) -> Vec<(String, Option<String>, Option<String>)> {
    re_deplist()
        .captures_iter(deps)
        .map(|c| {
            (
                c[1].to_string(),
                c.get(2).map(|m| m.as_str().to_string()),
                c.get(3).map(|m| m.as_str().to_string()),
            )
        })
        .collect()
}

/// Perl `split('[\s,]', $s)`: leading empty fields stay, trailing ones go.
fn split_qual(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = s.split(|c: char| is_space(c) || c == ',').collect();
    while v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

/// Does a `[arch,proj]` qualifier exclude the dependency?
fn qualifier_excludes(qual: &str, arch: &str, proj: &str) -> bool {
    let q = qual.trim_start_matches(is_space);
    let q = q.strip_prefix('[').unwrap_or(q);
    let q = q.strip_suffix(']').unwrap_or(q);
    let mut isneg = false;
    let mut bad: Option<bool> = None;
    for item in split_qual(q) {
        let item = match item.strip_prefix('!') {
            Some(i) => {
                isneg = true;
                i
            }
            None => item,
        };
        if bad.is_none() && !isneg {
            bad = Some(true);
        }
        if isneg {
            if item == arch || item == proj {
                return true;
            }
        } else if item == arch || item == proj {
            bad = Some(false);
        }
    }
    bad == Some(true)
}

/// Parses a spec file or a configuration, like `Build::Rpm::parse`.
#[must_use]
pub fn parse(config: &SpecConfig, source: Source, mut xspec: Option<&mut Vec<XEntry>>) -> Parsed {
    let mut ret = Parsed::default();
    let lines: Vec<String> = match source {
        Source::Lines(l) => l,
        Source::File(path) => match std::fs::read(path) {
            Ok(b) => {
                let text = String::from_utf8_lossy(&b).into_owned();
                text.split_inclusive('\n')
                    .map(|l| l.strip_suffix('\n').unwrap_or(l).to_string())
                    .collect()
            }
            Err(e) => {
                let msg = e.to_string();
                let msg = msg.split(" (os error").next().unwrap_or(&msg).to_string();
                eprintln!("{}: {msg}", path.display());
                ret.error = Some(format!("open {}: {msg}", path.display()));
                return ret;
            }
        },
    };
    let mut st = State::default();
    let mut macro_lines = config.macros.iter();
    let mut spec_lines = lines.into_iter();
    let (mut exclarch, mut badarch): (Option<Vec<String>>, Option<Vec<String>>) = (None, None);
    let (mut subpacks, mut packdeps, mut prereqs): (Vec<String>, Vec<String>, Vec<String>) =
        Default::default();
    let mut hasnfb: Option<String> = None;
    let mut nfbline: Option<usize> = None;
    let (mut skip, mut main_preamble, mut preamble, mut hasif, mut ifdeps) =
        (0u32, true, true, false, false);
    loop {
        let inspec;
        let mut line = if let Some(m) = macro_lines.next() {
            inspec = false;
            m.clone()
        } else {
            inspec = true;
            match spec_lines.next() {
                Some(l) => l,
                None => break,
            }
        };
        if !inspec && macro_lines.len() == 0 {
            hasif = false;
        }
        if inspec {
            if let Some(x) = xspec.as_mut() {
                x.push(XEntry::Line(line.clone()));
            }
        }
        if let Some(c) = re_nfb().captures(&line) {
            if hasnfb.is_some() {
                if inspec {
                    mark_unused(&mut xspec);
                }
                continue;
            }
            hasnfb = Some(c[1].to_string());
            nfbline = if inspec {
                xspec.as_ref().map(|x| x.len() - 1)
            } else {
                None
            };
            continue;
        }
        if line.trim_start_matches(is_space).starts_with('#') && !re_buildcomment().is_match(&line)
        {
            continue;
        }
        if skip == 0 && line.contains('%') {
            line = expand_line(&mut st, line);
        }
        if re_else().is_match(&line) {
            if skip < 2 {
                skip = 1 - skip;
            }
            continue;
        }
        if re_endif().is_match(&line) {
            skip = skip.saturating_sub(1);
            continue;
        }
        if skip > 0 && re_if_any().is_match(&line) {
            skip += 1;
        }
        if skip > 0 {
            mark_unused(&mut xspec);
            if re_dep_tag().is_match(&line) {
                ifdeps = true;
            }
            continue;
        }
        if let Some(c) = re_ifarch().captures(&line) {
            let (what, rest) = (c[1].to_string(), c[2].to_string());
            let (key, default_unknown) = match what.as_str() {
                "ifarch" | "ifnarch" => ("_target_cpu", "unknown"),
                "ifhostarch" | "ifnhostarch" => ("hostarch", "unknown"),
                _ => ("_target_os", "unknown"),
            };
            let cur = truthy_or(st.macros.get(key), default_unknown);
            let found = rest.split(is_space).any(|w| w == cur);
            let negated = what.starts_with("ifn");
            if found == negated {
                skip = 1;
            }
            hasif = true;
            continue;
        }
        if let Some(c) = re_if().captures(&line) {
            let v = expr(&c[1], 0).map(|(v, _)| if v.truthy() { v.squash_zeros() } else { v });
            if !v.is_some_and(|v| v.truthy()) {
                skip = 1;
            }
            hasif = true;
            continue;
        }
        if main_preamble {
            if let Some(c) = re_main_tag().captures(&line) {
                let k = c[1].to_lowercase();
                ret.fields.insert(k.clone(), c[2].to_string());
                st.macros.insert(k, c[2].to_string());
            } else if let Some(c) = re_src_tag().captures(&line) {
                ret.fields.insert(c[1].to_lowercase(), c[2].to_string());
            } else if let Some(c) = re_exclusive().captures(&line) {
                exclarch
                    .get_or_insert_with(Vec::new)
                    .extend(awk_split(&c[1]));
            } else if let Some(c) = re_exclude().captures(&line) {
                badarch
                    .get_or_insert_with(Vec::new)
                    .extend(awk_split(&c[1]));
            }
        }
        if !subpacks.is_empty() && preamble && ret.fields.contains_key("version") {
            if let Some(c) = re_version().captures(&line) {
                if ret.fields["version"] != c[1] {
                    ret.multiversion = true;
                }
            }
        }
        if let Some(c) = re_prereq().captures(&line) {
            for (pack, _, _) in dep_triples(&c[1]) {
                if pack.starts_with('/') {
                    ifdeps = true;
                    if !config.fileprovides.contains(&pack) {
                        continue;
                    }
                }
                if !prereqs.contains(&pack) {
                    prereqs.push(pack);
                }
            }
            continue;
        }
        if preamble {
            if let Some(c) = re_dep_tag().captures(&line) {
                let (what, deps) = (c[1].to_string(), c[2].to_string());
                if hasif {
                    ifdeps = true;
                }
                let arch = st.macros.get("_target_cpu").cloned().unwrap_or_default();
                let proj = st
                    .macros
                    .get("_target_project")
                    .cloned()
                    .unwrap_or_default();
                let mut replace = false;
                let mut ndeps: Vec<String> = Vec::new();
                for (pack, vers, qual) in dep_triples(&deps) {
                    if let Some(q) = qual {
                        replace = true;
                        if qualifier_excludes(&q, &arch, &proj) {
                            continue;
                        }
                    }
                    let mut vers = vers.unwrap_or_default();
                    for (from, to) in [("=>", ">="), ("=<", "<=")] {
                        if let Some(p) = vers.find(from) {
                            vers.replace_range(p..p + 2, to);
                            break;
                        }
                    }
                    ndeps.push(format!("{pack}{vers}"));
                }
                if ndeps.iter().any(|d| d.starts_with('-')) {
                    replace = true;
                }
                let lw = what.to_lowercase();
                if lw != "buildrequires" && lw != "buildprereq" {
                    packdeps.extend(ndeps.iter().map(|d| format!("-{d}")));
                    continue;
                }
                if hasnfb.is_some()
                    && ndeps
                        .iter()
                        .filter(|d| matches!(d.as_str(), "glibc" | "rpm" | "gcc" | "bash"))
                        .count()
                        > 2
                {
                    mark_unused(&mut xspec);
                    continue;
                }
                packdeps.extend(ndeps.iter().cloned());
                if inspec && replace {
                    if let Some(last) = xspec.as_mut().and_then(|x| x.last_mut()) {
                        let cn: Vec<&str> = ndeps
                            .iter()
                            .filter(|d| !d.starts_with('-'))
                            .map(String::as_str)
                            .collect();
                        let text = if cn.is_empty() {
                            String::new()
                        } else {
                            format!("{what}:  {}", cn.join(" "))
                        };
                        *last = XEntry::Pair(last.orig(), Some(text));
                    }
                }
                continue;
            }
        }
        if let Some(c) = re_package().captures(&line) {
            if c.get(1).is_some() {
                subpacks.push(c[2].to_string());
            } else if let Some(n) = ret.fields.get("name") {
                subpacks.push(format!("{n}-{}", &c[2]));
            }
            preamble = true;
            main_preamble = false;
        }
        if re_section().is_match(&line) {
            main_preamble = false;
            preamble = false;
        }
        if config.save_expanded {
            if let Some(last) = xspec.as_mut().and_then(|x| x.last_mut()) {
                *last = XEntry::Pair(last.orig(), Some(line.clone()));
            }
        }
    }
    if let Some(nfb) = hasnfb {
        if packdeps.is_empty() {
            packdeps = awk_split(&nfb);
        } else if let (Some(i), Some(x)) = (nfbline, xspec.as_mut()) {
            x[i] = XEntry::Pair(x[i].orig(), None);
        }
    }
    if let Some(n) = ret.fields.get("name") {
        subpacks.insert(0, n.clone());
    }
    ret.subpacks = subpacks;
    ret.exclarch = exclarch;
    ret.badarch = badarch;
    ret.deps = packdeps;
    ret.prereqs = prereqs;
    ret.configdependent = ifdeps;
    ret.skipsrcrpm = st.macros.get("skipsrcrpm").cloned();
    ret
}
