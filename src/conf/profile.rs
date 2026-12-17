//! Build profiles assembled from configuration sections.
use super::{decode_passwd, encode_passwd, Config, GENERAL_DEFAULTS};
use crate::error::{Error, Result};
use crate::log;
use crate::safe_url::SafeUrl;
use crate::util::{expanduser, substitute};
use std::fmt::Write;

/// An `[obs.*]` or `[repo.*]` section.
#[derive(Clone, Debug)]
pub struct Section {
    /// Section name, e.g. `repo.tizen_base`.
    pub name: String,
    /// Location with credentials.
    pub url: SafeUrl,
    /// OBS base project.
    pub base: Option<String>,
    /// OBS target project.
    pub target: Option<String>,
}

/// Everything a `[profile.*]` section resolves to.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    /// Full section name, including the `profile.` prefix.
    pub name: String,
    /// User shared by the profile's sections.
    pub user: Option<String>,
    /// Password shared by the profile's sections.
    pub password: Option<String>,
    /// OBS server.
    pub obs: Option<Section>,
    /// Binary package repositories, in configuration order.
    pub repos: Vec<Section>,
    /// Source manifest location (full / deps builds).
    pub source: Option<Section>,
    /// Dependency graph location (deps builds).
    pub depends: Option<Section>,
    /// Package list location (full / deps builds).
    pub pkgs: Option<Section>,
    /// Profile specific build root.
    pub buildroot: Option<String>,
    /// Profile specific build configuration file.
    pub buildconf: Option<String>,
    /// Packages never built with this profile.
    pub exclude_packages: Vec<String>,
}

impl Profile {
    fn section(
        &self,
        name: &str,
        url: &str,
        user: Option<String>,
        pw: Option<String>,
    ) -> Result<Section> {
        let user = user.filter(|u| !u.is_empty()).or(self.user.clone());
        let pw = pw.filter(|p| !p.is_empty()).or(self.password.clone());
        let parsed =
            SafeUrl::new(url, user, pw).map_err(|e| Error::Config(format!("{e} for {url}")))?;
        Ok(Section {
            name: name.to_string(),
            url: parsed,
            base: None,
            target: None,
        })
    }

    fn dump(&self) -> String {
        let mut out = String::new();
        let dump_section = |out: &mut String, s: &Section| {
            let _ = writeln!(out, "[{}]\nurl = {}", s.name, s.url);
            if let Some(u) = s
                .url
                .user
                .as_ref()
                .filter(|u| Some(*u) != self.user.as_ref())
            {
                let _ = writeln!(out, "user = {u}");
            }
            if let Some(p) = s
                .url
                .passwd
                .as_ref()
                .filter(|p| Some(*p) != self.password.as_ref())
            {
                let _ = writeln!(out, "passwdx = {}", encode_passwd(p));
            }
            if let Some(b) = &s.base {
                let _ = writeln!(out, "base_prj = {b}");
            }
            if let Some(t) = &s.target {
                let _ = writeln!(out, "target_prj = {t}");
            }
            out.push('\n');
        };
        if let Some(obs) = &self.obs {
            dump_section(&mut out, obs);
        }
        for r in &self.repos {
            dump_section(&mut out, r);
        }
        let _ = writeln!(out, "[{}]", self.name);
        if let Some(obs) = &self.obs {
            let _ = writeln!(out, "obs = {}", obs.name);
        }
        if !self.repos.is_empty() {
            let names: Vec<&str> = self.repos.iter().map(|r| r.name.as_str()).collect();
            let _ = writeln!(out, "repos = {}", names.join(", "));
        }
        out.push('\n');
        out
    }
}

impl Config {
    /// Resolves the profile selected with `-P`, or the configured default.
    ///
    /// # Errors
    /// Fails if the profile or any section it references is missing or invalid.
    pub fn profile(&self, selected: Option<&str>) -> Result<Profile> {
        if let Some(p) = selected {
            let name = if p.starts_with("profile.") {
                p.to_string()
            } else {
                format!("profile.{p}")
            };
            return self.profile_by_name(&name);
        }
        if let Some(name) = self.opt("general", "profile") {
            return self.profile_by_name(&name);
        }
        let profile = self.profile_from_subcommand_style()?;
        let mut out = format!("[general]\nprofile = {}\n", profile.name);
        for opt in self.options("general") {
            let val = self.get("general", &opt)?;
            if !GENERAL_DEFAULTS.iter().any(|(k, v)| *k == opt && *v == val) {
                let _ = writeln!(out, "{opt} = {val}");
            }
        }
        out.push('\n');
        out.push_str(&profile.dump());
        std::fs::write(expanduser("~/.gbs.conf.template"), out)
            .map_err(|e| Error::Config(e.to_string()))?;
        log::warning("subcommand oriented style of config is deprecated. Please check ~/.gbs.conf.template, a new profile oriented style of config which was converted from your current settings.");
        Ok(profile)
    }

    fn interpolated(&self, value: &str) -> Result<String> {
        let mut vars = Vec::new();
        for (k, _) in GENERAL_DEFAULTS {
            let mut v = self.get("general", k)?;
            if *k == "work_dir" && v == "." {
                v = crate::util::s(crate::util::abspath("."));
            }
            vars.push((*k, v));
        }
        Ok(expanduser(&substitute(value, &vars)?))
    }

    fn url_section(&self, p: &Profile, id: &str) -> Result<Section> {
        let url = self.interpolated(&self.get(id, "url")?)?;
        p.section(id, &url, self.opt(id, "user"), self.opt(id, "passwd"))
    }

    fn profile_by_name(&self, name: &str) -> Result<Profile> {
        if !name.starts_with("profile.") {
            return Err(Error::Config(format!("section name specified by  general.profile must start with string \"profile.\": {name}")));
        }
        if !self.has_section(name) {
            return Err(Error::Config(format!("no such section: {name}")));
        }
        let or_general = |k: &str| {
            self.opt(name, k)
                .filter(|v| !v.is_empty())
                .or_else(|| self.opt("general", k).filter(|v| !v.is_empty()))
        };
        let mut p = Profile {
            name: name.to_string(),
            user: or_general("user"),
            password: or_general("passwd"),
            ..Profile::default()
        };
        if let Some(obs) = self.opt(name, "obs").filter(|v| !v.is_empty()) {
            if !obs.starts_with("obs.") {
                return Err(Error::Config(format!(
                    "obs section name should start with string \"obs.\": {obs}"
                )));
            }
            let mut sec = self.url_section(&p, &obs)?;
            sec.base = self.opt(&obs, "base_prj");
            sec.target = self.opt(&obs, "target_prj");
            p.obs = Some(sec);
        }
        for repo in self
            .opt(name, "repos")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
        {
            if repo.starts_with("repo.") {
                let sec = self.url_section(&p, repo)?;
                p.repos.push(sec);
            } else if !repo.is_empty() {
                log::warning(&format!(
                    "ignore {repo}, repo section name should start with string \"repo.\""
                ));
            }
        }
        let linked = |k: &str| -> Result<Option<Section>> {
            match self.opt(name, k).filter(|v| !v.is_empty()) {
                Some(id) => self.url_section(&p, &id).map(Some),
                None => Ok(None),
            }
        };
        let (source, depends, pkgs) = (linked("source")?, linked("depends")?, linked("pkgs")?);
        (p.source, p.depends, p.pkgs) = (source, depends, pkgs);
        p.buildroot = self.opt(name, "buildroot").filter(|v| !v.is_empty());
        if let Some(c) = self.opt(name, "buildconf").filter(|v| !v.is_empty()) {
            p.buildconf = Some(self.interpolated(&c)?);
        }
        if let Some(e) = self.opt(name, "exclude_packages") {
            p.exclude_packages = e
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect();
        }
        Ok(p)
    }

    fn profile_from_subcommand_style(&self) -> Result<Profile> {
        let mut p = Profile {
            name: "profile.current".into(),
            ..Profile::default()
        };
        if let Some(addr) = self
            .opt("remotebuild", "build_server")
            .filter(|v| !v.is_empty())
        {
            let mut sec = p.section(
                "obs.remotebuild",
                &addr,
                self.opt("remotebuild", "user"),
                self.opt("remotebuild", "passwd"),
            )?;
            sec.base = self.opt("remotebuild", "base_prj");
            sec.target = self.opt("remotebuild", "target_prj");
            p.obs = Some(sec);
        }
        type Entry = (Option<String>, Option<String>, Option<String>);
        let mut repos: std::collections::BTreeMap<String, Entry> = Default::default();
        for opt in self
            .options("build")
            .into_iter()
            .filter(|o| o.starts_with("repo"))
        {
            let bad = || Error::Config(format!("invalid repo option: {opt}"));
            let (key, field) = opt.split_once('.').ok_or_else(bad)?;
            let value = self.get("build", &opt)?;
            let e = repos.entry(key.to_string()).or_default();
            match field {
                "url" => e.0 = Some(value),
                "user" => e.1 = Some(value),
                "passwdx" => e.2 = Some(decode_passwd(&value)?),
                _ => return Err(bad()),
            }
        }
        for (key, (url, user, pw)) in repos {
            let url =
                url.ok_or_else(|| Error::Config(format!("URL is not specified for {key}")))?;
            let sec = p.section(&format!("repo.{key}"), &url, user, pw)?;
            p.repos.push(sec);
        }
        Ok(p)
    }
}
