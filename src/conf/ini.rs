//! INI files with Python `configparser` semantics and in-place editing.
use crate::error::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Sections = BTreeMap<String, BTreeMap<String, String>>;

/// One parsed config layer. Keeps the original lines so edits preserve comments.
#[derive(Debug, Default, Clone)]
pub struct Ini {
    sections: Sections,
    lines: Vec<String>,
    path: Option<PathBuf>,
}

fn header(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    Some(&rest[..rest.rfind(']')?])
}

fn option(line: &str) -> Option<(String, String)> {
    let i = line.find(['=', ':'])?;
    Some((
        line[..i].trim().to_lowercase(),
        line[i + 1..].trim().to_string(),
    ))
}

impl Ini {
    /// Parses INI text.
    ///
    /// # Errors
    /// Fails on content before the first section header or on a line without a delimiter.
    pub fn parse(text: &str, origin: &str) -> Result<Ini> {
        let mut ini = Ini {
            lines: text.split_inclusive('\n').map(str::to_string).collect(),
            ..Ini::default()
        };
        let (mut sect, mut opt): (Option<String>, Option<(String, usize)>) = (None, None);
        for (no, raw) in text.lines().enumerate() {
            let t = raw.trim();
            if t.starts_with(['#', ';']) {
                continue;
            }
            let indent = raw.len() - raw.trim_start().len();
            if let (Some(s), Some((o, base))) = (&sect, &opt) {
                if t.is_empty() || indent > *base {
                    let v = ini
                        .sections
                        .get_mut(s)
                        .and_then(|m| m.get_mut(o))
                        .expect("open option");
                    v.push('\n');
                    v.push_str(t);
                    continue;
                }
            }
            if t.is_empty() {
                continue;
            }
            if let Some(h) = header(t) {
                ini.sections.entry(h.to_string()).or_default();
                (sect, opt) = (Some(h.to_string()), None);
            } else {
                let Some(s) = &sect else {
                    return Err(Error::Config(format!("config file error:File contains no section headers. file: '{origin}', line: {}", no + 1)));
                };
                let Some((k, v)) = option(t).filter(|(k, _)| !k.is_empty()) else {
                    return Err(Error::Config(format!("config file error:Source contains parsing errors: '{origin}' [line {}]: {t}", no + 1)));
                };
                ini.sections
                    .get_mut(s)
                    .expect("current section")
                    .insert(k.clone(), v);
                opt = Some((k, indent));
            }
        }
        for v in ini.sections.values_mut().flat_map(|m| m.values_mut()) {
            v.truncate(v.trim_end().len());
        }
        Ok(ini)
    }

    /// Loads an INI file, remembering its path for [`Ini::save`].
    ///
    /// # Errors
    /// Fails if the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Ini> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("config file error:{}: {e}", path.display())))?;
        let mut ini = Ini::parse(&text, &path.display().to_string())?;
        ini.path = Some(path.to_path_buf());
        Ok(ini)
    }

    /// Section names, excluding `DEFAULT`.
    pub fn section_names(&self) -> impl Iterator<Item = &String> {
        self.sections.keys().filter(|s| *s != "DEFAULT")
    }

    /// Whether the named section exists.
    pub fn has_section(&self, s: &str) -> bool {
        s != "DEFAULT" && self.sections.contains_key(s)
    }

    /// Option names visible in a section (including `DEFAULT`), or `None` if absent.
    pub fn options(&self, s: &str) -> Option<Vec<String>> {
        let mut keys: Vec<String> = self.sections.get(s)?.keys().cloned().collect();
        if let Some(d) = self.sections.get("DEFAULT") {
            keys.extend(d.keys().cloned());
        }
        Some(keys)
    }

    fn raw(&self, s: &str, o: &str) -> Option<&String> {
        let sect = self.sections.get(s)?;
        sect.get(o).or_else(|| self.sections.get("DEFAULT")?.get(o))
    }

    /// Reads an option with `%(name)s` interpolation applied.
    ///
    /// # Errors
    /// Fails if the section or option is missing, or interpolation is invalid.
    pub fn get(&self, s: &str, o: &str) -> Result<String> {
        if !self.sections.contains_key(s) {
            return Err(Error::Config(format!("No section: '{s}'")));
        }
        let o = o.to_lowercase();
        let raw = self
            .raw(s, &o)
            .ok_or_else(|| Error::Config(format!("No option '{o}' in section: '{s}'")))?;
        self.interpolate(s, raw, 0)
    }

    fn interpolate(&self, s: &str, value: &str, depth: usize) -> Result<String> {
        if depth > 10 {
            return Err(Error::Config(format!(
                "interpolation too deep in section '{s}'"
            )));
        }
        let mut out = String::new();
        let mut rest = value;
        while let Some(i) = rest.find('%') {
            out.push_str(&rest[..i]);
            rest = &rest[i + 1..];
            if let Some(r) = rest.strip_prefix('%') {
                out.push('%');
                rest = r;
            } else if let Some((key, r)) = rest.strip_prefix('(').and_then(|r| r.split_once(")s")) {
                let raw = self.raw(s, &key.to_lowercase()).ok_or_else(|| {
                    Error::Config(format!(
                        "Bad value substitution: key '{key}' not found in section '{s}'"
                    ))
                })?;
                out.push_str(&self.interpolate(s, raw, depth + 1)?);
                rest = r;
            } else {
                return Err(Error::Config(format!(
                    "'%' must be followed by '%' or '(' in section '{s}'"
                )));
            }
        }
        out.push_str(rest);
        Ok(out)
    }

    /// Sets a value in memory only.
    pub fn set(&mut self, s: &str, o: &str, v: &str) {
        self.sections
            .entry(s.to_string())
            .or_default()
            .insert(o.to_lowercase(), v.to_string());
    }

    /// Sets `option = value` in both the parsed view and the file text.
    ///
    /// An existing line for `option` or `replace` is rewritten in place (with
    /// `comment` inserted above it); otherwise the option is appended to the section.
    pub fn set_in_file(
        &mut self,
        s: &str,
        o: &str,
        v: &str,
        replace: Option<&str>,
        comment: Option<&str>,
    ) {
        self.set(s, o, v);
        if let (Some(r), Some(m)) = (replace, self.sections.get_mut(s)) {
            m.remove(r);
        }
        let new_line = format!("{o} = {v}\n");
        let comment = comment.map(|c| format!("{}\n", c.trim_end_matches('\n')));
        let (mut cur, mut opt, mut written, mut last) =
            (None::<String>, String::new(), None::<usize>, None::<usize>);
        let mut kept: Vec<String> = Vec::with_capacity(self.lines.len() + 4);
        for line in std::mem::take(&mut self.lines) {
            let t = line.trim();
            let mut keep = Some(line.clone());
            if !t.is_empty() && !line.starts_with(['#', ';']) {
                let hit = |name: &str| name == o || Some(name) == replace;
                let ours = cur.as_deref() == Some(s);
                if line.starts_with(char::is_whitespace) && ours && hit(&opt) {
                    keep = None;
                } else if let Some(h) = header(&line) {
                    (cur, opt) = (Some(h.to_string()), String::new());
                } else if let Some((k, _)) = option(&line) {
                    opt = k;
                    if ours && hit(&opt) {
                        keep = match written {
                            Some(_) => None,
                            None => {
                                written = Some(kept.len());
                                Some(new_line.clone())
                            }
                        };
                    }
                }
            }
            if let Some(l) = keep {
                kept.push(l);
                if cur.as_deref() == Some(s) && !t.is_empty() && !t.starts_with(['#', ';']) {
                    last = Some(kept.len());
                }
            }
        }
        if let Some(l) = kept.last_mut() {
            if !l.ends_with('\n') {
                l.push('\n');
            }
        }
        let (at, mut add) = match (written, last) {
            (Some(i), _) => (i, Vec::new()),
            (None, Some(i)) => (i, Vec::new()),
            (None, None) => {
                let mut v = Vec::new();
                if !kept.is_empty() {
                    v.push("\n".to_string());
                }
                v.push(format!("[{s}]\n"));
                (kept.len(), v)
            }
        };
        add.extend(comment);
        if written.is_none() {
            add.push(new_line);
        }
        kept.splice(at..at, add);
        self.lines = kept;
    }

    /// The current file text.
    pub fn text(&self) -> String {
        self.lines.concat()
    }

    /// Writes the edited text back to the file it was loaded from.
    ///
    /// # Errors
    /// Fails if the file cannot be written.
    pub fn save(&self) -> Result<()> {
        if let Some(p) = &self.path {
            std::fs::write(p, self.text())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Ini;
    fn p(t: &str) -> Ini {
        Ini::parse(t, "t").unwrap()
    }
    #[test]
    fn interpolation_and_default() {
        let i = p("[DEFAULT]\nroot = /r\n[a]\nx = %(root)s/y\nz: 100%%\n");
        assert_eq!(i.get("a", "X").unwrap(), "/r/y");
        assert_eq!(i.get("a", "z").unwrap(), "100%");
    }
    #[test]
    fn continuation() {
        assert_eq!(
            p("[a]\nk = one\n  two\nn = 3\n").get("a", "k").unwrap(),
            "one\ntwo"
        );
    }
    #[test]
    fn errors() {
        assert!(Ini::parse("k = v\n", "t").is_err());
        assert!(Ini::parse("[a]\nnonsense\n", "t").is_err());
        assert!(p("[a]\nk = %(nope)s\n").get("a", "k").is_err());
        assert!(p("[a]\nk = 5%\n").get("a", "k").is_err());
        assert!(p("[a]\nk = %(k)s\n").get("a", "k").is_err());
        assert!(p("[a]\n").get("b", "k").is_err());
    }
    #[test]
    fn replace_keeps_comments() {
        let mut i = p("# top\n[a]\npasswd = x\nurl = u\n");
        i.set_in_file("a", "passwdx", "ENC", Some("passwd"), Some("# warn"));
        assert_eq!(i.text(), "# top\n[a]\n# warn\npasswdx = ENC\nurl = u\n");
    }
    #[test]
    fn append_to_section_and_new_section() {
        let mut i = p("[a]\nk = 1\n[b]\nz = 2\n");
        i.set_in_file("a", "n", "v", None, None);
        assert_eq!(i.text(), "[a]\nk = 1\nn = v\n[b]\nz = 2\n");
        i.set_in_file("c", "q", "w", None, None);
        assert!(i.text().ends_with("\n[c]\nq = w\n"));
    }
    proptest::proptest! {
        #[test]
        fn set_then_reparse(v in "[a-zA-Z0-9/_.-]{1,30}") {
            let mut i = p("[s]\nkey = old\nother = 1\n");
            i.set_in_file("s", "key", &v, None, None);
            proptest::prop_assert_eq!(p(&i.text()).get("s", "key").unwrap(), v);
        }
    }
}
