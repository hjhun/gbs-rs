//! Port of `Build::Rpm::verscmp`: rpm-style version comparison.
use std::cmp::Ordering;

fn sign(o: Ordering) -> i32 {
    match o {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

fn strip_nonalnum(s: &str) -> &str {
    s.trim_start_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '~'))
}

fn split_while(s: &str, f: impl Fn(char) -> bool) -> (&str, &str) {
    let n = s.find(|c: char| !f(c)).unwrap_or(s.len());
    s.split_at(n)
}

/// `verscmp_part`: compares one version or release component.
#[must_use]
pub fn verscmp_part(s1: Option<&str>, s2: Option<&str>) -> i32 {
    let (Some(mut a), Some(mut b)) = (s1, s2) else {
        return match (s1, s2) {
            (None, Some(_)) => -1,
            (Some(_), None) => 1,
            _ => 0,
        };
    };
    if a == b {
        return 0;
    }
    loop {
        a = strip_nonalnum(a);
        b = strip_nonalnum(b);
        if let Some(r) = a.strip_prefix('~') {
            a = r;
            if let Some(r) = b.strip_prefix('~') {
                b = r;
                continue;
            }
            return -1;
        }
        if b.starts_with('~') {
            return 1;
        }
        if a.is_empty() {
            return if b.is_empty() { 0 } else { -1 };
        }
        if b.is_empty() {
            return 1;
        }
        let r = if a.starts_with(|c: char| c.is_ascii_digit()) {
            let (x1, ra) = split_while(a, |c| c.is_ascii_digit());
            let (x2, rb) = split_while(b, |c| c.is_ascii_digit());
            (a, b) = (ra, rb);
            if x2.is_empty() {
                return 1;
            }
            let (x1, x2) = (x1.trim_start_matches('0'), x2.trim_start_matches('0'));
            if x1.len() == x2.len() {
                sign(x1.cmp(x2))
            } else {
                sign(x1.len().cmp(&x2.len()))
            }
        } else {
            let (x1, ra) = split_while(a, |c| c.is_ascii_alphabetic());
            let (x2, rb) = split_while(b, |c| c.is_ascii_alphabetic());
            (a, b) = (ra, rb);
            if x1.is_empty() || x2.is_empty() {
                return -1;
            }
            sign(x1.cmp(x2))
        };
        if r != 0 {
            return if r > 0 { 1 } else { -1 };
        }
    }
}

/// Splits `[epoch:]version[-release]`.
fn split_evr(s: &str) -> (String, &str, Option<&str>) {
    let (epoch, rest) = match s.split_once(':') {
        Some((e, r)) if !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()) => {
            (e.to_string(), r)
        }
        _ => ("0".to_string(), s),
    };
    match rest.rfind('-') {
        Some(p) => (epoch, &rest[..p], Some(&rest[p + 1..])),
        None => (epoch, rest, None),
    }
}

/// `verscmp`: -1, 0 or 1; `dtest` ignores a missing version or release.
#[must_use]
pub fn verscmp(s1: &str, s2: &str, dtest: bool) -> i32 {
    if s1 == s2 {
        return 0;
    }
    let (e1, v1, r1) = split_evr(s1);
    let (e2, v2, r2) = split_evr(s2);
    if e1 != e2 {
        let r = verscmp_part(Some(&e1), Some(&e2));
        if r != 0 {
            return r;
        }
    }
    if dtest && (v1.is_empty() || v2.is_empty()) {
        return 0;
    }
    if v1 != v2 {
        let r = verscmp_part(Some(v1), Some(v2));
        if r != 0 {
            return r;
        }
    }
    let (r1, r2) = (r1.unwrap_or(""), r2.unwrap_or(""));
    if dtest && (r1.is_empty() || r2.is_empty()) {
        return 0;
    }
    if r1 != r2 {
        return verscmp_part(Some(r1), Some(r2));
    }
    0
}
