//! rpm-md repository discovery: real repository URLs and the build configuration.
use crate::error::{gbs, Result};
use crate::safe_url::SafeUrl;
use crate::{http, log};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Reads a file, transparently gunzipping `*.gz`.
///
/// # Errors
/// Fails if the file cannot be read or decompressed.
pub fn read_maybe_gz(path: &Path) -> Result<Vec<u8>> {
    let raw = std::fs::read(path)?;
    if path.extension().is_some_and(|e| e == "gz") {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(raw.as_slice()).read_to_end(&mut out)?;
        return Ok(out);
    }
    Ok(raw)
}

/// Contents of `builddata/build.xml`.
#[derive(Debug, Default, PartialEq)]
struct BuildMeta {
    buildconf: Option<String>,
    repos: Vec<String>,
    archs: Vec<String>,
    id: Option<String>,
}

fn parse_build_xml(text: &str) -> Option<BuildMeta> {
    let doc = match roxmltree::Document::parse(text) {
        Ok(d) => d,
        Err(e) => {
            log::warning(&format!("Not well formed xml: {e}"));
            return None;
        }
    };
    let root = doc.root_element();
    if root.attribute("version").is_some() {
        log::warning("new format repo structure has not been supportted well, please upgrade your gbs to latest version");
        return None;
    }
    let child = |name: &str| root.children().find(|n| n.has_tag_name(name));
    let text_of = |n: roxmltree::Node| n.text().unwrap_or("").trim().to_string();
    let list = |outer: &str, inner: &str| -> Vec<String> {
        child(outer)
            .map(|n| {
                n.children()
                    .filter(|c| c.has_tag_name(inner))
                    .map(text_of)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(BuildMeta {
        buildconf: child("buildconf").map(text_of).filter(|s| !s.is_empty()),
        repos: list("repos", "repo"),
        archs: list("archs", "arch"),
        id: child("id").map(text_of),
    })
}

/// `href` of the `<data type=kind>` entry in a repomd.xml document.
fn repomd_location(text: &str, kind: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let data = doc
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "data" && n.attribute("type") == Some(kind))?;
    let loc = data
        .children()
        .find(|n| n.tag_name().name() == "location")?;
    loc.attribute("href").map(str::to_string)
}

/// Architectures present in the local rpm-md repositories among `repos`.
pub fn local_archs(repos: &[SafeUrl]) -> Result<BTreeSet<String>> {
    let mut archs = BTreeSet::new();
    for repo in repos.iter().filter(|r| r.is_local()) {
        let Ok(rd) = std::fs::read_dir(Path::new(repo.as_str()).join("repodata")) else {
            continue;
        };
        let primary = rd.flatten().map(|e| e.path()).find(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            n.contains("primary.") && n.ends_with(".gz")
        });
        let Some(primary) = primary else { continue };
        let text = String::from_utf8_lossy(&read_maybe_gz(&primary)?).into_owned();
        let doc = roxmltree::Document::parse(&text)
            .map_err(|e| crate::error::Error::Gbs(format!("{}: {e}", primary.display())))?;
        for n in doc.descendants().filter(|n| n.tag_name().name() == "arch") {
            match n.text().unwrap_or("") {
                "noarch" | "src" | "" => {}
                "i386" | "i486" | "i586" | "i686" => {
                    archs.insert("i586".to_string());
                }
                a => {
                    archs.insert(a.to_string());
                }
            }
        }
    }
    Ok(archs)
}

/// Resolved view of the configured repositories.
pub struct RepoParser<'a> {
    cachedir: &'a Path,
    local: Vec<SafeUrl>,
    standard: Vec<SafeUrl>,
    by_arch: HashMap<String, Vec<SafeUrl>>,
    /// Build configuration file found in the repositories, if any.
    pub buildconf: Option<PathBuf>,
    /// Decompressed primary.xml of the last standard repository, if any.
    pub primary: Option<String>,
}

impl<'a> RepoParser<'a> {
    /// Probes `repos`, downloading metadata into `cachedir`.
    ///
    /// # Errors
    /// Fails on persistent download errors.
    pub fn new(repos: &[SafeUrl], cachedir: &'a Path) -> Result<Self> {
        let mut p = RepoParser {
            cachedir,
            local: vec![],
            standard: vec![],
            by_arch: HashMap::new(),
            buildconf: None,
            primary: None,
        };
        for repo in repos {
            if !repo.is_local() {
                p.probe(repo)?;
            } else if Path::new(repo.as_str()).exists() {
                p.local.push(repo.clone());
            } else {
                log::warning(&format!("No such repo path:{repo}"));
            }
        }
        Ok(p)
    }

    fn fetch(&self, url: &SafeUrl, no_cache: bool) -> Result<Option<PathBuf>> {
        let name = url
            .as_str()
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty() && *n != "..")
            .unwrap_or("index");
        let dest = self.cachedir.join(name);
        Ok(http::grab(url, &dest, no_cache)?.then_some(dest))
    }

    fn is_standard(&self, repo: &SafeUrl) -> Result<bool> {
        Ok(self
            .fetch(&repo.join("repodata/repomd.xml"), true)?
            .is_some())
    }

    fn fetch_meta(&self, base: &SafeUrl) -> Result<Option<BuildMeta>> {
        match self.fetch(&base.join("builddata/build.xml"), false)? {
            Some(f) => Ok(parse_build_xml(&String::from_utf8_lossy(&std::fs::read(
                f,
            )?))),
            None => Ok(None),
        }
    }

    fn conf_from_meta(&mut self, base: &SafeUrl, meta: &BuildMeta) -> Result<()> {
        if self.buildconf.is_some() {
            return Ok(());
        }
        let Some(name) = &meta.buildconf else {
            log::warning(&format!("No build.conf in build.xml of repo: {base}"));
            return Ok(());
        };
        if let Some(f) = self.fetch(&base.join(&format!("builddata/{name}")), false)? {
            let id = meta.id.as_deref().unwrap_or("");
            let Some((release, _)) = id.split_once('_') else {
                return gbs(format!("unexpected build id in build.xml: '{id}'"));
            };
            let target = f.with_file_name(format!("{}.conf", release.replace('-', "")));
            std::fs::rename(&f, &target)?;
            self.buildconf = Some(target);
        }
        Ok(())
    }

    fn read_standard(&mut self, repo: &SafeUrl) -> Result<()> {
        let Some(md) = self.fetch(&repo.join("repodata/repomd.xml"), false)? else {
            return Ok(());
        };
        let text = String::from_utf8_lossy(&std::fs::read(md)?).into_owned();
        if let Some(href) = repomd_location(&text, "build") {
            if let Some(f) = self.fetch(&repo.join(&href), false)? {
                let target = f.with_file_name("build.conf");
                std::fs::write(&target, read_maybe_gz(&f)?)?;
                self.buildconf = Some(target);
            }
        }
        if let Some(href) = repomd_location(&text, "primary") {
            if let Some(f) = self.fetch(&repo.join(&href), false)? {
                self.primary = Some(String::from_utf8_lossy(&read_maybe_gz(&f)?).into_owned());
            }
        }
        Ok(())
    }

    fn probe(&mut self, repo: &SafeUrl) -> Result<()> {
        if self.is_standard(repo)? {
            self.standard.push(repo.clone());
            self.read_standard(repo)?;
            if self.buildconf.is_none() {
                let latest = repo.join("../../../../");
                if let Some(meta) = self.fetch_meta(&latest)? {
                    self.conf_from_meta(&latest, &meta)?;
                }
            }
            return Ok(());
        }
        match self.fetch_meta(repo)? {
            Some(meta) => {
                for arch in &meta.archs {
                    for r in &meta.repos {
                        let url = repo.join(&format!("repos/{r}/{arch}/packages"));
                        if self.is_standard(&url)? {
                            self.by_arch.entry(arch.clone()).or_default().push(url);
                        }
                    }
                }
                self.conf_from_meta(repo, &meta)
            }
            None if self.fetch(&repo.join("build.xml"), false)?.is_some() => {
                gbs("Maybe you are using new designed repo, and please specify real RPM repo with repodata under it.")
            }
            None => Ok(()),
        }
    }

    /// Usable repositories for `arch`, local ones first.
    pub fn repos_for(&self, arch: &str) -> Vec<SafeUrl> {
        let key = if matches!(arch, "ia32" | "i686" | "i586") {
            "ia32"
        } else {
            arch
        };
        let mut all: Vec<SafeUrl> = self.local.iter().chain(&self.standard).cloned().collect();
        all.extend(self.by_arch.get(key).into_iter().flatten().cloned());
        all.retain(|u| {
            let ok = u.as_str().starts_with("http://")
                || u.as_str().starts_with("https://")
                || (u.is_local() && Path::new(u.as_str()).exists());
            if !ok {
                log::warning(&format!("ignore invalid repo url: {u}"));
            }
            ok
        });
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn url(s: &str) -> SafeUrl {
        SafeUrl::new(s, None, None).unwrap()
    }
    #[test]
    fn build_xml() {
        let m = parse_build_xml("<build><buildconf> a.conf </buildconf><id>tizen-x_1</id><repos><repo>r</repo></repos><archs><arch>armv7l</arch></archs></build>").unwrap();
        assert_eq!(m.buildconf.as_deref(), Some("a.conf"));
        assert_eq!(
            (m.repos, m.archs),
            (vec!["r".to_string()], vec!["armv7l".to_string()])
        );
        assert!(parse_build_xml("<build version='2'/>").is_none());
        assert!(parse_build_xml("<broken").is_none());
    }
    #[test]
    fn repomd() {
        let x = "<repomd xmlns='http://x'><data type='build'><location href='repodata/b.gz'/></data></repomd>";
        assert_eq!(
            repomd_location(x, "build").as_deref(),
            Some("repodata/b.gz")
        );
        assert_eq!(repomd_location(x, "primary"), None);
    }
    #[test]
    fn archs_from_local_primary() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("repodata")).unwrap();
        let f = std::fs::File::create(d.path().join("repodata/abc-primary.xml.gz")).unwrap();
        let mut gz = flate2::write::GzEncoder::new(f, Default::default());
        gz.write_all(b"<metadata><package><arch>i686</arch></package><package><arch>noarch</arch></package><package><arch>armv7l</arch></package></metadata>").unwrap();
        gz.finish().unwrap();
        let got = local_archs(&[url(d.path().to_str().unwrap())]).unwrap();
        assert_eq!(got.into_iter().collect::<Vec<_>>(), ["armv7l", "i586"]);
    }
    #[test]
    fn local_only_repos_need_no_network() {
        let d = tempfile::tempdir().unwrap();
        let p = RepoParser::new(
            &[url(d.path().to_str().unwrap()), url("/no/such/dir")],
            d.path(),
        )
        .unwrap();
        assert_eq!(p.repos_for("x86_64").len(), 1);
    }
}
