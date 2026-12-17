//! Minimal RPM spec header parser (Name / Version / Release).
use crate::error::{gbs, Result};
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;

/// The spec fields gbs needs.
#[derive(Debug, Default, PartialEq)]
pub struct Spec {
    /// Source package name.
    pub name: String,
    /// Version without epoch.
    pub version: String,
    /// Release tag.
    pub release: String,
    /// First `Source`/`Source0` value, macros expanded.
    pub source: String,
}

/// Reads and parses a spec file.
///
/// # Errors
/// Fails if the file cannot be read or has no `Name:` tag.
pub fn parse_file(path: &Path) -> Result<Spec> {
    let bytes = std::fs::read(path)
        .map_err(|e| crate::error::Error::Gbs(format!("{}: {e}", path.display())))?;
    let spec = parse(&String::from_utf8_lossy(&bytes));
    if spec.name.is_empty() {
        return gbs(format!(
            "can't parse Name from spec file {}",
            path.display()
        ));
    }
    Ok(spec)
}

fn expand(value: &str, macros: &HashMap<String, String>) -> String {
    let re = Regex::new(r"%\{\??([A-Za-z_][A-Za-z0-9_]*)\}").expect("static regex");
    let mut cur = value.to_string();
    for _ in 0..8 {
        let next = re
            .replace_all(&cur, |c: &regex::Captures| match macros.get(&c[1]) {
                Some(v) => v.clone(),
                None if c[0].starts_with("%{?") => String::new(),
                None => c[0].to_string(),
            })
            .into_owned();
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

/// Parses the main-package header of spec text, expanding simple macros.
///
/// ```
/// let s = gbs_rs::spec::parse("%define base foo\nName: %{base}-bar\nVersion: 1:2.3\nRelease: 4\n");
/// assert_eq!((s.name.as_str(), s.version.as_str(), s.release.as_str()), ("foo-bar", "2.3", "4"));
/// ```
pub fn parse(text: &str) -> Spec {
    let mut macros = HashMap::new();
    let mut spec = Spec::default();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("%define ").or(t.strip_prefix("%global ")) {
            if let Some((k, v)) = rest.trim().split_once(char::is_whitespace) {
                let v = expand(v.trim(), &macros);
                macros.insert(k.to_string(), v);
            }
            continue;
        }
        let Some((tag, value)) = t.split_once(':') else {
            continue;
        };
        let value = expand(value.trim(), &macros);
        let slot = match tag.trim().to_ascii_lowercase().as_str() {
            "name" => &mut spec.name,
            "version" => &mut spec.version,
            "release" => &mut spec.release,
            "source" | "source0" => &mut spec.source,
            _ => continue,
        };
        if slot.is_empty() {
            *slot = value.clone();
            macros.insert(tag.trim().to_ascii_lowercase(), value);
        }
    }
    if let Some((_, v)) = spec.version.split_once(':') {
        spec.version = v.to_string();
    }
    spec
}

#[cfg(test)]
mod tests {
    #[test]
    fn optional_macro_expands_to_empty() {
        assert_eq!(super::parse("Name: a%{?suffix}\n").name, "a");
    }
    #[test]
    fn missing_name_is_an_error() {
        let f = tempfile::NamedTempFile::new().unwrap();
        assert!(super::parse_file(f.path()).is_err());
    }
}
