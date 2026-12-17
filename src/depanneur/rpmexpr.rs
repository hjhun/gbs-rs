//! Port of `Build::Rpm::expr`, the `%if` expression evaluator.
//!
//! Values follow Perl scalar semantics because the original relies on them:
//! tokens are strings, a quoted string keeps its quotes, and comparisons pick
//! string or numeric mode from the left operand.

/// A Perl-like scalar.
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    /// String value (numbers from the tokenizer stay strings).
    S(String),
    /// Numeric result of an operator.
    N(f64),
}

impl V {
    /// Perl truthiness: empty string, "0" and 0 are false.
    #[must_use]
    pub fn truthy(&self) -> bool {
        match self {
            V::S(s) => !(s.is_empty() || s == "0"),
            V::N(n) => *n != 0.0,
        }
    }

    fn text(&self) -> String {
        match self {
            V::S(s) => s.clone(),
            V::N(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n}")
                }
            }
        }
    }

    fn num(&self) -> f64 {
        match self {
            V::N(n) => *n,
            V::S(s) => perl_num(s),
        }
    }

    /// `s/^0+/0/` applied to a string value.
    pub fn squash_zeros(self) -> V {
        match self {
            V::S(s) => {
                let rest = s.trim_start_matches('0');
                if rest.len() == s.len() {
                    V::S(s)
                } else {
                    V::S(format!("0{rest}"))
                }
            }
            n => n,
        }
    }

    fn is_quoted(&self) -> bool {
        matches!(self, V::S(s) if s.starts_with('"'))
    }
}

/// Perl string to number: the longest numeric prefix, else 0.
fn perl_num(s: &str) -> f64 {
    let t = s.trim_start_matches(is_space);
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == ds || (i == ds + 1 && b[ds] == b'.') {
        return 0.0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let es = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > es {
            i = j;
        }
    }
    t[..i].parse().unwrap_or(0.0)
}

/// Perl `\s`.
#[must_use]
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

fn word_len(s: &str, digits_only: bool) -> usize {
    s.bytes()
        .take_while(|b| {
            if digits_only {
                b.is_ascii_digit()
            } else {
                b.is_ascii_alphanumeric() || *b == b'_'
            }
        })
        .count()
}

fn flag(b: bool) -> V {
    V::N(if b { 1.0 } else { 0.0 })
}

/// Evaluates `expr` at precedence level `lev`.
///
/// Returns the value and the unparsed rest, or `None` on a syntax error.
#[must_use]
pub fn expr(input: &str, lev: u8) -> Option<(V, String)> {
    let mut e = input.trim_start_matches(is_space).to_string();
    let (mut v, rest) = if let Some(inner) = e.strip_prefix('(') {
        let (v, r) = expr(inner, 0)?;
        let r = r.strip_prefix(')')?.to_string();
        (v, r)
    } else if let Some(inner) = e.strip_prefix('!') {
        let (v, r) = expr(inner, 5)?;
        let v = if v.truthy() { v.squash_zeros() } else { v };
        (
            if v.truthy() {
                V::S(String::new())
            } else {
                V::N(1.0)
            },
            r,
        )
    } else if let Some(inner) = e.strip_prefix('-') {
        let (v, r) = expr(inner, 5)?;
        (V::N(-v.num()), r)
    } else if word_len(&e, true) > 0 {
        let n = word_len(&e, true);
        (V::S(e[..n].to_string()), e[n..].to_string())
    } else if word_len(&e, false) > 0 {
        let n = word_len(&e, false);
        (V::S(format!("\"{}\"", &e[..n])), e[n..].to_string())
    } else if e.starts_with('"') && e[1..].contains('"') {
        let end = 1 + e[1..].find('"')? + 1;
        (V::S(e[..end].to_string()), e[end..].to_string())
    } else {
        return None;
    };
    e = rest;
    if lev >= 5 {
        return Some((v, e));
    }
    loop {
        e = e.trim_start_matches(is_space).to_string();
        let op = [
            "&&", "||", ">=", "<=", "==", "!=", ">", "<", "+", "-", "*", "/",
        ]
        .into_iter()
        .find(|o| e.starts_with(o));
        let Some(op) = op else {
            if let Some(c) = e.chars().next().filter(|c| matches!(c, '=' | '&' | '|')) {
                eprintln!("syntax error while parsing {c}{c}");
            }
            return Some((v, e));
        };
        let (min_stop, sub) = match op {
            "&&" | "||" => (1, 1),
            ">=" | "<=" | "==" | "!=" | ">" | "<" => (2, 2),
            "+" | "-" => (3, 3),
            _ => (u8::MAX, 4),
        };
        if lev > min_stop {
            return Some((v, e));
        }
        let (v2, r) = expr(&e[op.len()..], sub)?;
        e = r;
        v = match op {
            "&&" | "||" => {
                let (a, b) = (v.squash_zeros(), v2.squash_zeros());
                if (op == "&&") == a.truthy() {
                    b
                } else {
                    a
                }
            }
            "+" => V::N(v.num() + v2.num()),
            "-" => V::N(v.num() - v2.num()),
            "*" => V::N(v.num() * v2.num()),
            "/" => {
                if v2.num() == 0.0 {
                    return None;
                }
                V::N(v.num() / v2.num())
            }
            _ => {
                let r = if v.is_quoted() {
                    let (a, b) = (v.text(), v2.text());
                    match op {
                        ">=" => a >= b,
                        ">" => a > b,
                        "<=" => a <= b,
                        "<" => a < b,
                        "==" => a == b,
                        _ => a != b,
                    }
                } else {
                    let (a, b) = (v.num(), v2.num());
                    match op {
                        ">=" => a >= b,
                        ">" => a > b,
                        "<=" => a <= b,
                        "<" => a < b,
                        "==" => a == b,
                        _ => a != b,
                    }
                };
                flag(r)
            }
        };
    }
}
