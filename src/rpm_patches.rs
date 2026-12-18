//! Patch import for the in-process `git-import-srpm`: apply the patches a spec
//! lists on top of the imported sources (one commit each), then remove them
//! from the spec and the packaging directory.
//!
//! Only the plain forms are handled (`PatchN:` tags with `%patchN [-pM]`
//! macros, uncompressed files, all patches applied); the plan is built before
//! the repository is touched so everything else can fall back to gbp.
use regex::Regex;
use std::collections::BTreeSet;

/// One patch of the series, in application order.
#[derive(Debug, PartialEq, Eq)]
pub struct PatchRef {
    /// File name inside the packaging directory.
    pub file: String,
    /// `-p` level.
    pub strip: i64,
}

/// What `import_spec_patches` will do.
#[derive(Debug)]
pub struct Plan {
    /// Patches in the order they are applied.
    pub series: Vec<PatchRef>,
    /// The spec without patch tags and macros.
    pub new_spec: String,
}

struct Lines {
    text: Vec<String>,
    alive: Vec<bool>,
}

impl Lines {
    fn prev(&self, i: usize) -> Option<usize> {
        (0..i).rev().find(|j| self.alive[*j])
    }
    fn next(&self, i: usize) -> Option<usize> {
        (i + 1..self.text.len()).find(|j| self.alive[*j])
    }
    /// Deletes line `i` and returns its predecessor, as gbp's linked list does.
    fn delete(&mut self, i: usize) -> Option<usize> {
        let p = self.prev(i);
        self.alive[i] = false;
        p
    }
}

/// Parses `%patch` arguments; `None` for anything but `-p`/`-P`/`-s`.
fn macro_opts(args: &str) -> Option<(Option<i64>, Option<i64>)> {
    let toks: Vec<&str> = args.split_whitespace().collect();
    let (mut strip, mut num) = (None, None);
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        let take = |flag: &str, i: &mut usize| -> Option<i64> {
            let rest = &t[flag.len()..];
            if rest.is_empty() {
                *i += 1;
                toks.get(*i)?.parse().ok()
            } else {
                rest.parse().ok()
            }
        };
        if t.starts_with("-p") {
            strip = Some(take("-p", &mut i)?);
        } else if t.starts_with("-P") {
            num = Some(take("-P", &mut i)?);
        } else if t != "-s" {
            return None;
        }
        i += 1;
    }
    Some((strip, num))
}

/// Builds the plan from the raw spec text and the expanded patch file names
/// (number -> file). `None` when gbp's own handling is needed.
pub fn plan(spec: &str, expanded: &[(i64, String)]) -> Option<Plan> {
    if spec.contains('\r') || spec.to_lowercase().contains("gbp-") {
        return None;
    }
    let tag_re = Regex::new(r"(?i)^([a-z]+)([0-9]+)?\s*:\s*(\S(?:.*\S)?)\s*$").ok()?;
    let dir_re = Regex::new(r"(?i)^%([a-z]+)([0-9]+)?(?:\s+(.*))?$").ok()?;
    let sections = [
        "package",
        "description",
        "prep",
        "build",
        "install",
        "clean",
        "check",
        "pre",
        "preun",
        "post",
        "postun",
        "verifyscript",
        "files",
        "changelog",
        "triggerin",
        "triggerpostin",
        "triggerun",
        "triggerpostun",
    ];
    let mut lines = Lines {
        text: spec.split_inclusive('\n').map(str::to_string).collect(),
        alive: Vec::new(),
    };
    lines.alive = vec![true; lines.text.len()];
    let mut tags: Vec<(usize, i64)> = Vec::new();
    let mut macros: Vec<(usize, i64, Option<i64>)> = Vec::new();
    let mut in_preamble = true;
    for (i, raw) in lines.text.iter().enumerate() {
        if in_preamble {
            if let Some(m) = tag_re.captures(raw) {
                if m[1].eq_ignore_ascii_case("patch") {
                    let num = m.get(2).map_or(Some(-1), |n| n.as_str().parse().ok())?;
                    tags.push((i, num));
                }
                continue;
            }
        }
        let line = raw.trim_end_matches('\n');
        if let Some(m) = dir_re.captures(line) {
            let name = m[1].to_lowercase();
            if name == "patch" {
                let (strip, pnum) = macro_opts(m.get(3)?.as_str())?;
                let id = match (m.get(2), pnum) {
                    (Some(n), _) => n.as_str().parse().ok()?,
                    (None, Some(p)) => p,
                    (None, None) => -1,
                };
                macros.push((i, id, strip));
            }
            if sections.contains(&name.as_str()) {
                in_preamble = false;
            }
        }
    }
    let tag_nums: BTreeSet<i64> = tags.iter().map(|t| t.1).collect();
    if tag_nums.len() != tags.len() || tags.is_empty() {
        return None;
    }
    let mut series = Vec::new();
    let mut applied = BTreeSet::new();
    for (_, id, strip) in &macros {
        if tag_nums.contains(id) {
            let file = &expanded.iter().find(|(n, _)| n == id)?.1;
            if [".gz", ".bz2", ".xz", ".lzma", ".zip", ".tar", ".tgz"]
                .iter()
                .any(|e| file.ends_with(e))
            {
                return None;
            }
            series.push(PatchRef {
                file: file.clone(),
                strip: strip.unwrap_or(0),
            });
            applied.insert(*id);
        }
    }
    if applied != tag_nums {
        return None; // unapplied patches are handled by gbp
    }
    // update_patches([], {})
    let auto = Regex::new(r"(?i)^\s*#.*patch.*auto-generated").ok()?;
    let comment = Regex::new(r"(?i)^\s*#.+(patch|diff)(\.(gz|bz2|xz|lzma))?\s*$").ok()?;
    for (i, _) in &tags {
        let mut prev = lines.delete(*i);
        if let Some(p) = prev {
            if auto.is_match(lines.text[p].trim_end_matches('\n')) {
                prev = lines.delete(p);
            }
        }
        let _ = prev;
    }
    for (i, _, _) in &macros {
        let mut prev = lines.delete(*i)?;
        let next = lines.next(prev);
        if lines.text[prev].starts_with("%if")
            && next.is_some_and(|n| lines.text[n].starts_with("%endif"))
        {
            lines.delete(next?);
            prev = lines.delete(prev)?;
        }
        if comment.is_match(lines.text[prev].trim_end_matches('\n')) {
            lines.delete(prev);
        }
    }
    let new_spec: String = lines
        .text
        .iter()
        .zip(&lines.alive)
        .filter(|(_, a)| **a)
        .map(|(l, _)| l.as_str())
        .collect();
    Some(Plan { series, new_spec })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "Name: x\nPatch0: a.patch\nPatch1: b.patch\n%description\nd\n%prep\n%setup -q\n# a.patch\n%patch0 -p1\n%if 1\n%patch1 -p2\n%endif\n%build\n";

    #[test]
    fn removes_tags_macros_comments_and_empty_conditionals() {
        let p = plan(SPEC, &[(0, "a.patch".into()), (1, "b.patch".into())]).unwrap();
        assert_eq!(
            p.series,
            vec![
                PatchRef {
                    file: "a.patch".into(),
                    strip: 1
                },
                PatchRef {
                    file: "b.patch".into(),
                    strip: 2
                }
            ]
        );
        assert_eq!(
            p.new_spec,
            "Name: x\n%description\nd\n%prep\n%setup -q\n%build\n"
        );
    }

    #[test]
    fn unusual_forms_are_left_to_gbp() {
        let e = [(0, "a.patch".to_string())];
        assert!(plan(
            "Name: x\nPatch0: a.patch\n%prep\n%patch0 -p1 -b .orig\n",
            &e
        )
        .is_none());
        assert!(plan(
            "Name: x\nPatch0: a.patch\nPatch1: b.patch\n%prep\n%patch0\n",
            &e
        )
        .is_none());
        assert!(plan(
            "Name: x\nPatch0: a.patch.gz\n%prep\n%patch0 -p1\n",
            &[(0, "a.patch.gz".into())]
        )
        .is_none());
    }
}
