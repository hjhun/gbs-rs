//! Minimal streaming XML tokenizer for repository metadata.
//!
//! The Perl tools use XML::Parser event handlers; this yields the same
//! start / end / text events without building a tree, because Tizen
//! `primary.xml` files are tens of megabytes.

/// One parse event.
#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    /// Opening tag with its decoded attributes.
    Start(&'a str, Vec<(String, String)>),
    /// Closing tag.
    End(&'a str),
    /// Decoded character data.
    Text(String),
}

/// Decodes the predefined and numeric character references.
#[must_use]
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(end) = rest.find(';') else { break };
        let ent = &rest[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_attrs(mut s: &str) -> Result<Vec<(String, String)>, String> {
    let mut v = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Ok(v);
        }
        let eq = s.find('=').ok_or("bad attribute")?;
        let name = s[..eq].trim().to_string();
        let rest = s[eq + 1..].trim_start();
        let q = rest.chars().next().ok_or("bad attribute")?;
        if q != '"' && q != '\'' {
            return Err("unquoted attribute".into());
        }
        let close = rest[1..].find(q).ok_or("unterminated attribute")?;
        v.push((name, unescape(&rest[1..1 + close])));
        s = &rest[close + 2..];
    }
}

/// Walks `doc` and calls `f` for every event.
///
/// # Errors
/// Reports malformed markup.
pub fn walk<'a>(doc: &'a str, mut f: impl FnMut(Event<'a>)) -> Result<(), String> {
    let mut rest = doc;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            f(Event::Text(unescape(rest)));
            break;
        };
        if lt > 0 {
            f(Event::Text(unescape(&rest[..lt])));
        }
        rest = &rest[lt..];
        if let Some(r) = rest.strip_prefix("<!--") {
            let e = r.find("-->").ok_or("unterminated comment")?;
            rest = &r[e + 3..];
        } else if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let e = r.find("]]>").ok_or("unterminated CDATA")?;
            f(Event::Text(r[..e].to_string()));
            rest = &r[e + 3..];
        } else if let Some(r) = rest.strip_prefix("<?") {
            let e = r.find("?>").ok_or("unterminated processing instruction")?;
            rest = &r[e + 2..];
        } else if rest.starts_with("<!") {
            let e = rest.find('>').ok_or("unterminated declaration")?;
            rest = &rest[e + 1..];
        } else if let Some(r) = rest.strip_prefix("</") {
            let e = r.find('>').ok_or("unterminated end tag")?;
            f(Event::End(r[..e].trim()));
            rest = &r[e + 1..];
        } else {
            let r = &rest[1..];
            let mut quote = None;
            let mut end = None;
            for (i, c) in r.char_indices() {
                match (quote, c) {
                    (None, '"' | '\'') => quote = Some(c),
                    (Some(q), c) if c == q => quote = None,
                    (None, '>') => {
                        end = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let end = end.ok_or("unterminated start tag")?;
            let inner = &r[..end];
            let (inner, selfclose) = match inner.strip_suffix('/') {
                Some(i) => (i, true),
                None => (inner, false),
            };
            let name_end = inner.find(char::is_whitespace).unwrap_or(inner.len());
            let name = &inner[..name_end];
            f(Event::Start(name, parse_attrs(&inner[name_end..])?));
            if selfclose {
                f(Event::End(name));
            }
            rest = &r[end + 1..];
        }
    }
    Ok(())
}
