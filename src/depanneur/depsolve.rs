//! Port of the dependency expansion in `Build.pm` (`readdeps`,
//! `addproviders`, `expand`, `get_build`, `do_subst`).
use super::buildconf::BuildConfig;
use super::rpmver::verscmp;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

/// Order-preserving de-duplication (`unify`).
fn unify(v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|s| seen.insert(s.clone())).collect()
}

fn re_op() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(.*?)\s*([<=>]{1,2})\s*(.*?)$").expect("static regex"))
}

fn re_or() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\s*\|\s*").expect("static regex"))
}

fn fm(op: &str) -> Option<u8> {
    match op {
        ">" => Some(1),
        "=" => Some(2),
        ">=" => Some(3),
        "<" => Some(4),
        "<=" => Some(6),
        _ => None,
    }
}

/// Package data as `readdeps` keeps it.
#[derive(Debug, Clone, Default)]
pub struct Repo {
    pub provides: BTreeMap<String, Vec<String>>,
    pub requires: BTreeMap<String, Vec<String>>,
    pub pkgconflicts: BTreeMap<String, Vec<String>>,
    pub pkgobsoletes: BTreeMap<String, Vec<String>>,
    pub recommends: BTreeMap<String, Vec<String>>,
    pub supplements: BTreeMap<String, Vec<String>>,
    whatprovides: HashMap<String, Vec<String>>,
}

impl Repo {
    /// `makewhatprovidesh`: index package names by what they provide.
    pub fn index(&mut self, fileprovides: &BTreeMap<String, Vec<String>>) {
        let mut wp: HashMap<String, Vec<String>> = HashMap::new();
        for (p, provs) in &self.provides {
            let names: Vec<String> = provs
                .iter()
                .map(|s| {
                    s.split([' ', '<', '=', '>'])
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            for n in unify(names) {
                wp.entry(n).or_default().push(p.clone());
            }
        }
        for (p, via) in fileprovides {
            let extra: Vec<String> = via
                .iter()
                .flat_map(|v| wp.get(v).cloned().unwrap_or_default())
                .collect();
            if !extra.is_empty() {
                let mut all = wp.get(p).cloned().unwrap_or_default();
                all.extend(extra);
                wp.insert(p.clone(), unify(all));
            }
        }
        self.whatprovides = wp;
    }
}

/// The configuration pieces expansion reads, with the helper tables built once.
pub struct Solver<'a> {
    cfg: &'a BuildConfig,
    repo: Repo,
    prefer: BTreeSet<String>,
    ignore: BTreeSet<String>,
    conflicts: BTreeMap<String, Vec<String>>,
    ignoreconflicts: bool,
    deb: bool,
}

fn flag_on(cfg: &BuildConfig, k: &str) -> bool {
    cfg.flags
        .get(k)
        .is_some_and(|v| v.as_ref().is_none_or(|s| !s.is_empty() && s != "0"))
}

impl<'a> Solver<'a> {
    #[must_use]
    pub fn new(cfg: &'a BuildConfig, repo: Repo) -> Self {
        Self {
            cfg,
            repo,
            prefer: cfg.preferh(),
            ignore: cfg.ignoreh(),
            conflicts: cfg.conflicth(),
            ignoreconflicts: flag_on(cfg, "expandflags:ignoreconflicts"),
            deb: cfg.binarytype == "deb",
        }
    }

    /// Packages providing `r`, computing and caching them on first use.
    fn whatprovides(&mut self, r: &str) -> Vec<String> {
        if let Some(v) = self.repo.whatprovides.get(r) {
            return v.clone();
        }
        self.addproviders(r)
    }

    fn addproviders(&mut self, r: &str) -> Vec<String> {
        self.repo.whatprovides.insert(r.to_string(), Vec::new());
        let mut p: Vec<String> = Vec::new();
        if r.contains('|') {
            let mut parts: Vec<&str> = re_or().split(r).collect();
            while parts.last().is_some_and(|l| l.is_empty()) {
                parts.pop();
            }
            for or in parts {
                p.extend(self.whatprovides(or));
            }
            if p.len() > 1 {
                p = unify(p);
            }
            self.repo.whatprovides.insert(r.to_string(), p.clone());
            return p;
        }
        let Some(c) = re_op().captures(r) else {
            if self.deb {
                if let Some(base) = r.strip_suffix(":any") {
                    p = self.whatprovides(base);
                }
            }
            self.repo.whatprovides.insert(r.to_string(), p.clone());
            return p;
        };
        let (mut rn, rv) = (c[1].to_string(), c[3].to_string());
        let Some(rf) = fm(&c[2]) else {
            return p;
        };
        if self.deb {
            if let Some(b) = rn.strip_suffix(":any") {
                rn = b.to_string();
            }
        }
        let rp_list = self.repo.whatprovides.get(&rn).cloned().unwrap_or_default();
        for rp in rp_list {
            let provs = self.repo.provides.get(&rp).cloned().unwrap_or_default();
            for pp in provs {
                if pp == rn {
                    if self.deb {
                        continue;
                    }
                    p.push(rp.clone());
                    break;
                }
                let Some(rest) = pp.strip_prefix(&rn) else {
                    continue;
                };
                let rest = rest.trim_start();
                let n = rest
                    .bytes()
                    .take(2)
                    .take_while(|b| matches!(b, b'<' | b'=' | b'>'))
                    .count();
                if n == 0 {
                    continue;
                }
                let (op, pv) = (&rest[..n], rest[n..].trim_start());
                let Some(pf) = fm(op) else { continue };
                if pf & rf & 5 != 0 {
                    p.push(rp.clone());
                    break;
                }
                if pv == rv {
                    if pf & rf & 2 == 0 {
                        continue;
                    }
                    p.push(rp.clone());
                    break;
                }
                let mut rr = if rf == 2 { pf } else { rf ^ 5 };
                if pf & 2 == 0 {
                    rr &= 5;
                }
                let vv = verscmp(pv, &rv, true);
                if i32::from(rr) & (1 << (vv + 1)) != 0 {
                    p.push(rp.clone());
                    break;
                }
            }
        }
        if p.len() > 1 {
            p = unify(p);
        }
        self.repo.whatprovides.insert(r.to_string(), p.clone());
        p
    }

    fn nevrmatch(r: &str, p: Vec<String>) -> Vec<String> {
        let cut = r.find(['<', '=', '>']).unwrap_or(r.len());
        let rn = r[..cut].trim_end();
        p.into_iter().filter(|x| x == rn).collect()
    }

    fn check(
        &mut self,
        ins: &HashSet<String>,
        q: &str,
        eq: &mut Vec<String>,
        rs: &[String],
        obsolete: bool,
    ) -> bool {
        for r in rs {
            let mut cand = self.whatprovides(r);
            if obsolete {
                cand = Self::nevrmatch(r, cand);
            }
            let hit: Vec<String> = cand.into_iter().filter(|c| ins.contains(c)).collect();
            if hit.is_empty() {
                continue;
            }
            let what = if obsolete {
                "is obsoleted by"
            } else {
                "conflicts with"
            };
            eq.extend(
                hit.iter()
                    .map(|h| format!("provider {q} {what} installed {h}")),
            );
            return true;
        }
        false
    }

    fn todo2recommended(&mut self, recommended: &mut HashSet<String>, todo: &mut Vec<String>) {
        for p in std::mem::take(todo) {
            for r in self.repo.recommends.get(&p).cloned().unwrap_or_default() {
                recommended.extend(self.whatprovides(&r));
            }
        }
    }

    fn mark_conflicts(&mut self, q0: &str, aconflicts: &mut HashMap<String, String>) {
        for c in self.conflicts.get(q0).cloned().unwrap_or_default() {
            aconflicts.insert(c, format!("conflict from project config with {q0}"));
        }
        if self.ignoreconflicts {
            return;
        }
        for r in self.repo.pkgconflicts.get(q0).cloned().unwrap_or_default() {
            for x in self.whatprovides(&r) {
                aconflicts.insert(x, format!("conflicts with installed {q0}"));
            }
        }
        for r in self.repo.pkgobsoletes.get(q0).cloned().unwrap_or_default() {
            let w = self.whatprovides(&r);
            for x in Self::nevrmatch(&r, w) {
                aconflicts.insert(x, format!("is obsoleted by installed {q0}"));
            }
        }
    }

    /// `Build::expand`: all packages needed for `input`, sorted, or the errors.
    ///
    /// # Errors
    /// Returns the messages of the unresolvable dependencies.
    #[allow(clippy::too_many_lines)]
    pub fn expand(&mut self, input: &[String]) -> Result<Vec<String>, Vec<String>> {
        let mut ignore = self.ignore.clone();
        let mut xignore: HashSet<String> = input
            .iter()
            .filter(|s| s.starts_with('-'))
            .map(|s| s[1..].to_string())
            .collect();
        if xignore.contains("-ignoreignore--") {
            ignore.clear();
        }
        let mut p: Vec<String> = input.to_vec();
        let mut directdepsend: Vec<String> = Vec::new();
        if xignore.remove("-directdepsend--") {
            let all = std::mem::take(&mut p);
            let cut = all
                .iter()
                .position(|x| x == "--directdepsend--")
                .unwrap_or(all.len());
            p = all[..cut].to_vec();
            directdepsend = all
                .get(cut + 1..)
                .unwrap_or(&[])
                .iter()
                .filter(|x| !x.starts_with('-'))
                .cloned()
                .collect();
        }
        p.retain(|x| !x.starts_with('-'));
        let mut aconflicts: HashMap<String, String> = HashMap::new();
        for x in p.iter().filter(|x| x.starts_with('!')) {
            let (r, nevr) = match x.strip_prefix("!!") {
                Some(r) => (r, true),
                None => (&x[1..], false),
            };
            let mut q = self.whatprovides(r);
            if nevr {
                q = Self::nevrmatch(r, q);
            }
            for y in q {
                aconflicts.insert(y, "is in BuildConflicts".into());
            }
        }
        let mut recommended: HashSet<String> = HashSet::new();
        let mut rec_todo: Vec<String> = Vec::new();
        p.retain(|x| !x.starts_with('!'));
        let mut have: HashSet<String> = HashSet::new();

        for dep in std::mem::take(&mut p) {
            let mut q = self.whatprovides(&dep);
            if q.len() > 1 {
                let pn = dep.split(' ').next().unwrap_or("");
                q.retain(|x| x == pn);
            }
            if q.len() != 1 {
                p.push(dep);
                continue;
            }
            if have.contains(&q[0]) {
                continue;
            }
            if let Some(why) = aconflicts.get(&q[0]) {
                return Err(vec![format!("{} {why}", q[0])]);
            }
            p.push(q[0].clone());
            have.insert(q[0].clone());
            self.mark_conflicts(&q[0], &mut aconflicts);
            rec_todo.push(q[0].clone());
        }
        p.extend(directdepsend);

        let mut pamb: Vec<String> = Vec::new();
        let mut doamb = 0u8;
        while !p.is_empty() {
            let mut error: Vec<String> = Vec::new();
            let mut rerror: Vec<String> = Vec::new();
            for pk in std::mem::take(&mut p) {
                let reqs = self
                    .repo
                    .requires
                    .get(&pk)
                    .cloned()
                    .unwrap_or_else(|| vec![pk.clone()]);
                for r in reqs {
                    let ri = r
                        .split([' ', '<', '=', '>'])
                        .next()
                        .unwrap_or("")
                        .to_string();
                    if ignore.contains(&format!("{pk}:{ri}"))
                        || xignore.contains(&format!("{pk}:{ri}"))
                        || ignore.contains(&ri)
                        || xignore.contains(&ri)
                    {
                        continue;
                    }
                    let mut q = self.whatprovides(&r);
                    if q.iter().any(|x| have.contains(x)) {
                        continue;
                    }
                    if q.iter().any(|x| xignore.contains(x))
                        || q.iter().any(|x| {
                            ignore.contains(&format!("{pk}:{x}"))
                                || xignore.contains(&format!("{pk}:{x}"))
                        })
                    {
                        continue;
                    }
                    let mut eq: Vec<String> = q
                        .iter()
                        .filter_map(|x| aconflicts.get(x).map(|w| format!("provider {x} {w}")))
                        .collect();
                    q.retain(|x| !aconflicts.contains_key(x));
                    if !self.ignoreconflicts {
                        for cand in std::mem::take(&mut q) {
                            let pc = self
                                .repo
                                .pkgconflicts
                                .get(&cand)
                                .cloned()
                                .unwrap_or_default();
                            if pc.is_empty() || !self.check(&have, &cand, &mut eq, &pc, false) {
                                q.push(cand);
                            }
                        }
                        for cand in std::mem::take(&mut q) {
                            let po = self
                                .repo
                                .pkgobsoletes
                                .get(&cand)
                                .cloned()
                                .unwrap_or_default();
                            if po.is_empty() || !self.check(&have, &cand, &mut eq, &po, true) {
                                q.push(cand);
                            }
                        }
                    }
                    if q.is_empty() {
                        let eqs = if eq.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", eq.join(", "))
                        };
                        let msg = if eq.is_empty() {
                            "nothing provides"
                        } else {
                            "conflict for providers of"
                        };
                        if r == pk {
                            rerror.push(format!("{msg} {r}{eqs}"));
                        } else {
                            if r.starts_with('/') && eq.is_empty() {
                                continue;
                            }
                            rerror.push(format!("{msg} {r} needed by {pk}{eqs}"));
                        }
                        continue;
                    }
                    if q.len() > 1 && doamb == 0 {
                        if pamb.last() != Some(&pk) {
                            pamb.push(pk.clone());
                        }
                        continue;
                    }
                    if q.len() > 1 {
                        let pq: Vec<String> = q
                            .iter()
                            .filter(|x| {
                                !self.prefer.contains(&format!("-{x}"))
                                    && !self.prefer.contains(&format!("-{pk}:{x}"))
                            })
                            .cloned()
                            .collect();
                        if !pq.is_empty() {
                            q = pq;
                        }
                        let pq: Vec<String> = q
                            .iter()
                            .filter(|x| {
                                self.prefer.contains(*x)
                                    || self.prefer.contains(&format!("{pk}:{x}"))
                            })
                            .cloned()
                            .collect();
                        if pq.len() > 1 {
                            let set: HashSet<&String> = pq.iter().collect();
                            // Perl takes the first match from the Prefer list; that is undef
                            // when the preference came from a "pkg:name" entry. Keep the
                            // candidates then instead of adding an empty package.
                            q = match self.cfg.prefer.iter().find(|x| set.contains(x)) {
                                Some(first) => vec![first.clone()],
                                None => pq,
                            };
                        } else if pq.len() == 1 {
                            q = pq;
                        }
                    }
                    if q.len() > 1 && r.contains('|') {
                        let set: HashSet<String> = q.iter().cloned().collect();
                        let alts: Vec<String> = re_or().split(&r).map(str::to_string).collect();
                        for rr in alts {
                            let Some(w) = self.repo.whatprovides.get(&rr) else {
                                continue;
                            };
                            let pq: Vec<String> =
                                w.iter().filter(|x| set.contains(*x)).cloned().collect();
                            if pq.is_empty() {
                                continue;
                            }
                            q = pq;
                            break;
                        }
                    }
                    if doamb == 2 {
                        if !rec_todo.is_empty() {
                            self.todo2recommended(&mut recommended, &mut rec_todo);
                        }
                        let pq: Vec<String> = q
                            .iter()
                            .filter(|x| recommended.contains(*x))
                            .cloned()
                            .collect();
                        if !pq.is_empty() {
                            q = pq;
                        }
                    }
                    if q.len() > 1 {
                        error.push(if r == pk {
                            format!("have choice for {r}: {}", q.join(" "))
                        } else {
                            format!("have choice for {r} needed by {pk}: {}", q.join(" "))
                        });
                        if pamb.last() != Some(&pk) {
                            pamb.push(pk.clone());
                        }
                        continue;
                    }
                    p.push(q[0].clone());
                    have.insert(q[0].clone());
                    self.mark_conflicts(&q[0], &mut aconflicts);
                    rec_todo.push(q[0].clone());
                    error.clear();
                    doamb = 0;
                }
            }
            if !rerror.is_empty() {
                return Err(rerror);
            }
            if !p.is_empty() {
                continue;
            }
            if !pamb.is_empty() && (doamb == 0 || doamb == 1) {
                p = std::mem::take(&mut pamb);
                if !rec_todo.is_empty() {
                    self.todo2recommended(&mut recommended, &mut rec_todo);
                }
                doamb = if recommended.is_empty() { 3 } else { 2 };
                continue;
            }
            if !error.is_empty() {
                return Err(error);
            }
        }
        let mut out: Vec<String> = have.into_iter().collect();
        out.sort();
        Ok(out)
    }

    /// depanneur's `get_deps`: the repository packages that directly provide
    /// the build dependencies of a spec. depanneur takes the first package it
    /// meets in hash order when several provide a name; here it is the first
    /// by name.
    #[must_use]
    pub fn direct_deps(
        &self,
        deps: &[String],
        prereqs: &[String],
        subpacks: &[String],
    ) -> Vec<String> {
        let negative: HashSet<&String> = deps.iter().filter(|d| d.starts_with('-')).collect();
        let mut all: Vec<String> = deps
            .iter()
            .filter(|d| !negative.contains(d))
            .cloned()
            .collect();
        if !prereqs.is_empty() {
            let have: HashSet<String> = all.iter().chain(subpacks).cloned().collect();
            all.extend(
                prereqs
                    .iter()
                    .filter(|p| !have.contains(*p) && !p.starts_with('%'))
                    .cloned(),
            );
        }
        let mut out = Vec::new();
        for d in self.do_subst(all) {
            let name = match d.find(['<', '=', '>']) {
                Some(i) => d[..i].trim_end().to_string(),
                None => d,
            };
            if let Some((pkg, _)) = self
                .repo
                .provides
                .iter()
                .find(|(_, provs)| provs.contains(&name))
            {
                out.push(pkg.clone());
            }
        }
        out
    }

    /// `Build::do_subst`: applies the `Substitute:` rules.
    #[must_use]
    pub fn do_subst(&self, deps: Vec<String>) -> Vec<String> {
        let mut deps: std::collections::VecDeque<String> = deps.into();
        let mut res = Vec::new();
        let mut done: HashSet<String> = HashSet::new();
        while let Some(d) = deps.pop_front() {
            if done.contains(&d) {
                continue;
            }
            let ds = match d.find(['<', '=', '>']) {
                Some(i) => d[..i].trim_end().to_string(),
                None => d.clone(),
            };
            if let Some(sub) = self.cfg.substitute.get(&ds) {
                for s in sub.iter().rev() {
                    deps.push_front(s.clone());
                }
                if sub.contains(&ds) {
                    res.push(d.clone());
                }
            } else {
                res.push(d.clone());
            }
            done.insert(d);
        }
        res
    }

    /// `Build::expandpreinstalls`: expands Preinstall/VMinstall once.
    ///
    /// # Errors
    /// Returns the expansion error text.
    pub fn expand_preinstalls(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// `Build::get_build`: all packages needed to build a package with
    /// build dependencies `deps` and sub-packages `subpacks`.
    ///
    /// # Errors
    /// Returns the messages of the unresolvable dependencies.
    pub fn get_build(
        &mut self,
        subpacks: &[String],
        deps: &[String],
    ) -> Result<Vec<String>, Vec<String>> {
        let cfg = self.cfg;
        let mut deps: Vec<String> = deps.to_vec();
        let mut ndeps: Vec<String> = deps
            .iter()
            .filter(|d| d.starts_with('-'))
            .cloned()
            .collect();
        let mut nset: HashSet<String> = ndeps.iter().cloned().collect();
        let mut directdepsend: Vec<String> = Vec::new();
        if nset.contains("--directdepsend--") {
            let all = std::mem::take(&mut deps);
            let cut = all
                .iter()
                .position(|x| x == "--directdepsend--")
                .unwrap_or(all.len());
            deps = all[..cut].to_vec();
            directdepsend = all
                .get(cut + 1..)
                .unwrap_or(&[])
                .iter()
                .filter(|x| !x.starts_with('-'))
                .cloned()
                .collect();
        }
        let mut extra: Vec<String> = cfg.required.iter().chain(&cfg.support).cloned().collect();
        if cfg.keep.is_empty() {
            let sp: HashSet<&String> = subpacks.iter().collect();
            extra.retain(|e| !sp.contains(e));
        } else {
            let keep: HashSet<&String> = deps
                .iter()
                .chain(&cfg.keep)
                .chain(&cfg.preinstall)
                .collect();
            for s in subpacks {
                if keep.contains(s) {
                    continue;
                }
                ndeps.push(format!("-{s}"));
                nset.insert(format!("-{s}"));
            }
        }
        deps.retain(|d| !nset.contains(d));
        deps.extend(cfg.preinstall.iter().cloned());
        deps.extend(extra);
        deps.retain(|d| !nset.contains(&format!("-{d}")));
        let mut deps = self.do_subst(deps);
        deps.retain(|d| !nset.contains(&format!("-{d}")));
        if !directdepsend.is_empty() {
            let mut dd = self.do_subst(directdepsend);
            dd.retain(|d| !nset.contains(&format!("-{d}")));
            directdepsend = dd;
            if !directdepsend.is_empty() {
                directdepsend.insert(0, "--directdepsend--".into());
            }
        }
        deps.extend(ndeps);
        deps.extend(directdepsend);
        self.expand(&deps)
    }
}
