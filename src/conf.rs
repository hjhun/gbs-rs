//! Layered gbs.conf handling: project, user, system, then built-in defaults.
pub mod ini;
mod profile;

pub use profile::{Profile, Section};

use crate::error::{Error, Result};
use crate::log;
use crate::util::{abspath, expanduser, s};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ini::Ini;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const GENERAL_DEFAULTS: &[(&str, &str)] = &[
    ("tmpdir", "/var/tmp"),
    ("editor", ""),
    ("packaging_branch", "master"),
    ("upstream_branch", "upstream"),
    ("upstream_tag", "upstream/${upstreamversion}"),
    ("squash_patches_until", ""),
    ("buildroot", "~/GBS-ROOT/"),
    ("rpm_cache", "~/GBS-RPM"),
    ("packaging_dir", "packaging"),
    ("work_dir", "."),
    ("fallback_to_native", ""),
];

/// Encodes a password the way gbs stores it in `passwdx` (bz2 + base64; reversible).
///
/// ```
/// use gbs_rs::conf::{decode_passwd, encode_passwd};
/// assert_eq!(decode_passwd(&encode_passwd("secret")).unwrap(), "secret");
/// ```
pub fn encode_passwd(plain: &str) -> String {
    let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    enc.write_all(plain.as_bytes()).expect("writing to a Vec");
    B64.encode(enc.finish().expect("writing to a Vec"))
}

/// Decodes a `passwdx` value.
///
/// # Errors
/// Fails if the value is not base64-encoded bz2 data.
pub fn decode_passwd(encoded: &str) -> Result<String> {
    let bad = |e: &dyn std::fmt::Display| Error::Config(format!("passwdx:{e}"));
    let raw = B64.decode(encoded).map_err(|e| bad(&e))?;
    let mut out = String::new();
    bzip2::read::BzDecoder::new(raw.as_slice())
        .read_to_string(&mut out)
        .map_err(|e| bad(&e))?;
    Ok(out)
}

/// Returns true for the values gbs treats as boolean true.
pub fn is_true(value: &str) -> bool {
    matches!(
        value.to_lowercase().as_str(),
        "yes" | "on" | "1" | "true" | "enabled"
    )
}

/// Merged view over all configuration layers, highest priority first.
pub struct Config {
    files: Vec<PathBuf>,
    layers: Vec<Ini>,
}

fn lookup_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let cwd = abspath(".");
    if let Some(dir) = cwd
        .ancestors()
        .find(|d| d.join(".repo").exists() && d.join(".gbs.conf").exists())
    {
        paths.push(dir.join(".gbs.conf"));
    }
    for p in [
        cwd.join(".gbs.conf"),
        PathBuf::from(expanduser("~/.gbs.conf")),
        PathBuf::from("/etc/gbs.conf"),
    ] {
        if p.exists() && !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths
}

impl Config {
    /// Loads the default config files, creating `~/.gbs.conf` if none exists.
    ///
    /// # Errors
    /// Fails on unreadable or malformed config files.
    pub fn discover() -> Result<Config> {
        let mut files = lookup_paths();
        if files.is_empty() {
            use std::os::unix::fs::PermissionsExt;
            let path = expanduser("~/.gbs.conf");
            std::fs::write(&path, include_str!("conf/default.conf"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            log::warning(&format!("Created a new config file {path}. Please check and edit your authentication information."));
            files = lookup_paths();
        }
        Config::from_files(files)
    }

    /// Loads exactly the given files, first file having the highest priority.
    ///
    /// # Errors
    /// Fails on unreadable or malformed config files.
    pub fn from_files(files: Vec<PathBuf>) -> Result<Config> {
        let mut c = Config {
            files,
            layers: Vec::new(),
        };
        c.reload()?;
        Ok(c)
    }

    fn reload(&mut self) -> Result<()> {
        self.layers.clear();
        for f in &self.files {
            let mut ini = Ini::load(f)?;
            if ini.get("general", "work_dir").is_ok_and(|v| v == ".") {
                let dir = abspath(f);
                ini.set(
                    "general",
                    "work_dir",
                    &s(dir.parent().unwrap_or(Path::new("/"))),
                );
            }
            self.layers.push(ini);
        }
        let mut defaults = Ini::default();
        for (k, v) in GENERAL_DEFAULTS {
            defaults.set("general", k, v);
        }
        defaults.set("orphan-devel", "packaging_branch", "");
        self.layers.push(defaults);
        self.encode_plain_passwords();
        Ok(())
    }

    /// Adds a config file with the highest priority.
    ///
    /// # Errors
    /// Fails if the file does not exist or cannot be parsed.
    pub fn add(&mut self, path: &Path) -> Result<()> {
        if !path.exists() {
            return Err(Error::Config(format!(
                "Configuration file {} does not exist",
                path.display()
            )));
        }
        self.files.insert(0, path.to_path_buf());
        self.reload()
    }

    /// Adds `<workdir>/.gbs.conf` if present and `workdir` is not the current directory.
    ///
    /// # Errors
    /// Fails if the file cannot be parsed.
    pub fn read_local(&mut self, workdir: &Path) -> Result<()> {
        let conf = workdir.join(".gbs.conf");
        if conf.exists() && workdir != abspath(".") {
            self.add(&conf)?;
        }
        Ok(())
    }

    fn encode_plain_passwords(&mut self) {
        let comment = "# WARNING: passwordx can be decoded, don't expose gbs.conf to the outside";
        let mut keys = std::collections::BTreeSet::new();
        for l in &self.layers {
            for sec in l.section_names() {
                for k in l.options(sec).unwrap_or_default() {
                    if k.ends_with("passwd") {
                        keys.insert((sec.clone(), k));
                    }
                }
            }
        }
        let mut dirty = std::collections::BTreeSet::new();
        for (sec, key) in keys {
            for (i, l) in self.layers.iter_mut().enumerate() {
                let Ok(plain) = l.get(&sec, &key) else {
                    continue;
                };
                if plain.starts_with("${passwd}") {
                    continue;
                }
                l.set_in_file(
                    &sec,
                    &format!("{key}x"),
                    &encode_passwd(&plain),
                    Some(&key),
                    Some(comment),
                );
                dirty.insert(i);
            }
        }
        if !dirty.is_empty() {
            log::warning("plaintext password in config files will be replaced by encoded ones");
            for i in dirty {
                if let Err(e) = self.layers[i].save() {
                    log::warning(&format!("update config file error: {e}"));
                }
            }
        }
    }

    fn raw(&self, section: &str, opt: &str) -> Result<String> {
        let mut last = Error::Config(format!("No section: '{section}'"));
        for l in &self.layers {
            match l.get(section, opt) {
                Ok(v) => return Ok(v),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Gets a value. `passwd` is decoded from `passwdx`; `user` and `passwd`
    /// outside `[general]` may reference `${user}` / `${passwd}`.
    ///
    /// # Errors
    /// Fails if the option is not defined in any layer.
    pub fn get(&self, section: &str, opt: &str) -> Result<String> {
        let value = if opt == "passwd" {
            match self.raw(section, "passwd") {
                Ok(p) if !p.is_empty() => p,
                _ => decode_passwd(&self.raw(section, "passwdx")?)?,
            }
        } else {
            self.raw(section, opt)?
        };
        if section != "general" && matches!(opt, "passwd" | "user") && value.contains("${") {
            let g = |k| self.opt("general", k).unwrap_or_default();
            return crate::util::substitute(
                &value,
                &[("user", g("user")), ("passwd", g("passwd"))],
            );
        }
        Ok(value)
    }

    /// Like [`Config::get`], but `None` when the option is missing.
    pub fn opt(&self, section: &str, opt: &str) -> Option<String> {
        self.get(section, opt).ok()
    }

    /// Returns `arg` if given on the command line, otherwise the `[general]` value.
    ///
    /// # Errors
    /// Fails if neither is defined.
    pub fn arg_or(&self, arg: &Option<String>, opt: &str) -> Result<String> {
        match arg {
            Some(v) => Ok(v.clone()),
            None => self.get("general", opt),
        }
    }

    /// Like [`Config::arg_or`] for the packaging directory, without trailing slash.
    ///
    /// # Errors
    /// Fails if neither is defined.
    pub fn packaging_dir(&self, arg: &Option<String>) -> Result<String> {
        Ok(self
            .arg_or(arg, "packaging_dir")?
            .trim_end_matches('/')
            .to_string())
    }

    /// The configured temp directory.
    pub fn tmpdir(&self) -> String {
        self.get("general", "tmpdir")
            .unwrap_or_else(|_| "/var/tmp".into())
    }

    /// Branch holding packaging files in the orphan-devel layout (empty if unused).
    pub fn orphan_packaging(&self) -> String {
        self.get("orphan-devel", "packaging_branch")
            .unwrap_or_default()
    }

    fn has_section(&self, section: &str) -> bool {
        self.layers.iter().any(|l| l.has_section(section))
    }

    fn options(&self, section: &str) -> Vec<String> {
        let mut all: Vec<String> = self
            .layers
            .iter()
            .filter_map(|l| l.options(section))
            .flatten()
            .collect();
        all.sort();
        all.dedup();
        all
    }
}

#[cfg(test)]
mod tests;
