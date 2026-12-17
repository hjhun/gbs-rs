//! Port of \`BSSolv::depsort\` for dependency graphs without cycles, and the
//! reverse-dependency closure of depanneur's \`update_pkgrdeps\`.
use std::collections::{BTreeMap, HashMap, HashSet};

/// Orders \`packs\` so that dependencies come first.
///
/// Roots are taken in input order and dependencies are visited in reverse
/// list order, which reproduces the order BSSolv returns. Returns \`None\` when
/// the graph has a cycle: BSSolv's cycle breaking is not reproduced, so the
/// caller has to fall back to the Perl implementation.
#[must_use]
pub fn depsort(deps: &BTreeMap<String, Vec<String>>, packs: &[String]) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum S {
        Open,
        Done,
    }
    let known: HashSet<&String> = packs.iter().collect();
    let mut state: HashMap<&str, S> = HashMap::new();
    let mut out = Vec::with_capacity(packs.len());
    for root in packs {
        if state.contains_key(root.as_str()) {
            continue;
        }
        // Explicit stack: (node, next dependency index counted from the end).
        let mut stack: Vec<(&String, usize)> = vec![(root, 0)];
        state.insert(root, S::Open);
        while let Some(top) = stack.last_mut() {
            let list = deps.get(top.0).map_or(&[][..], Vec::as_slice);
            let relevant: Vec<&String> = list.iter().filter(|d| known.contains(d)).collect();
            if top.1 < relevant.len() {
                let d = relevant[relevant.len() - 1 - top.1];
                top.1 += 1;
                match state.get(d.as_str()) {
                    Some(S::Open) => return None,
                    Some(S::Done) => {}
                    None => {
                        state.insert(d, S::Open);
                        stack.push((d, 0));
                    }
                }
            } else {
                out.push(top.0.clone());
                state.insert(top.0, S::Done);
                stack.pop();
            }
        }
    }
    Some(out)
}

/// \`update_pkgrdeps\`: for each package, everything that depends on it,
/// directly or indirectly. \`order\` must be a \`depsort\` result.
#[must_use]
pub fn reverse_deps(
    deps: &BTreeMap<String, Vec<String>>,
    order: &[String],
) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for pkid in order {
        let mut notready: HashSet<&str> = HashSet::from([pkid.as_str()]);
        let mut rdeps: Vec<String> = Vec::new();
        for p in order {
            let blocked = deps
                .get(p)
                .is_some_and(|d| d.iter().any(|x| notready.contains(x.as_str())));
            if blocked {
                rdeps.push(p.clone());
                notready.insert(p);
            }
        }
        out.insert(pkid.clone(), rdeps);
    }
    out
}
