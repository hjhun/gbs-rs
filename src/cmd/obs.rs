//! The handful of OBS REST calls `remotebuild` needs, sent with `curl`.
use crate::error::{Error, Result};
use md5::{Digest, Md5};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// Request body of an API call.
pub enum Body<'a> {
    None,
    Text(&'a str),
    File(&'a Path),
}

/// Outcome of an API call that reached the server.
pub enum Reply {
    Ok(String),
    NotFound,
}

/// Transport for OBS API calls; the real one uses `curl`.
pub trait Transport {
    fn call(&self, method: &str, path: &str, body: Body) -> Result<Reply>;
}

/// Direct access to the OBS REST API through the `curl` program.
///
/// Credentials go to curl on stdin, never in argv. Certificates are verified.
pub struct ObsHttp {
    /// API base URL without credentials, e.g. `https://api.tizen.org`.
    pub base: String,
    /// `user:password`.
    pub userpwd: String,
}

impl Transport for ObsHttp {
    fn call(&self, method: &str, path: &str, body: Body) -> Result<Reply> {
        let url = format!("{}{}", self.base.trim_end_matches('/'), path);
        let mut args: Vec<String> = ["--silent", "--show-error", "--max-time", "300"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        args.extend([
            "--write-out".into(),
            "\n%{http_code}".into(),
            "-X".into(),
            method.into(),
        ]);
        let _text_file;
        match body {
            Body::None => {
                if method == "POST" || method == "PUT" {
                    args.extend(["--data-binary".into(), String::new()]);
                }
            }
            Body::Text(t) => {
                let f = tempfile::NamedTempFile::new()?;
                std::fs::write(f.path(), t)?;
                args.extend([
                    "-H".into(),
                    "Content-Type: application/xml".into(),
                    "--data-binary".into(),
                    format!("@{}", f.path().display()),
                ]);
                _text_file = f;
            }
            Body::File(f) => {
                args.extend([
                    "-H".into(),
                    "Content-Type: application/octet-stream".into(),
                    "--data-binary".into(),
                    format!("@{}", f.display()),
                ]);
            }
        }
        args.extend(["--url".into(), url]);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = crate::http::curl(&refs, Some(&self.userpwd))?;
        if !out.status.success() {
            return Err(Error::Obs(format!(
                "{method} {path}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
        match code.trim() {
            "404" => Ok(Reply::NotFound),
            c if c.starts_with('2') => Ok(Reply::Ok(body.to_string())),
            c => Err(Error::Obs(format!(
                "{method} {path}: HTTP {c}: {}",
                body.trim()
            ))),
        }
    }
}

/// Percent-encodes one path segment or query value.
pub fn enc(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b':' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn xml_escape(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn parse(text: &str) -> Result<roxmltree::Document<'_>> {
    roxmltree::Document::parse(text)
        .map_err(|e| Error::Obs(format!("unexpected response from OBS: {e}")))
}

fn md5_file(path: &Path) -> Result<String> {
    let digest = Md5::digest(std::fs::read(path)?);
    Ok(digest.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
}

/// Build status per repository, then per architecture.
pub type Results = BTreeMap<String, BTreeMap<String, String>>;

/// High level operations on top of a [`Transport`].
pub struct Api<'a, T: Transport> {
    pub t: &'a T,
    pub user: &'a str,
}

impl<T: Transport> Api<'_, T> {
    fn expect(&self, method: &str, path: &str, body: Body) -> Result<String> {
        match self.t.call(method, path, body)? {
            Reply::Ok(s) => Ok(s),
            Reply::NotFound => Err(Error::Obs(format!("{method} {path}: not found"))),
        }
    }

    pub fn exists(&self, prj: &str, pkg: Option<&str>) -> Result<bool> {
        let path = match pkg {
            Some(p) => format!("/source/{}/{}/_meta", enc(prj), enc(p)),
            None => format!("/source/{}/_meta", enc(prj)),
        };
        Ok(matches!(
            self.t.call("GET", &path, Body::None)?,
            Reply::Ok(_)
        ))
    }

    /// Repositories of a project with their architectures.
    pub fn repos(&self, prj: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let meta = self.expect("GET", &format!("/source/{}/_meta", enc(prj)), Body::None)?;
        let doc = parse(&meta)?;
        let mut out = BTreeMap::new();
        for r in doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name("repository"))
        {
            if let Some(name) = r.attribute("name") {
                let archs = r
                    .children()
                    .filter(|n| n.has_tag_name("arch"))
                    .filter_map(|n| n.text())
                    .map(str::to_string)
                    .collect();
                out.insert(name.to_string(), archs);
            }
        }
        Ok(out)
    }

    /// Creates `target`, copying build settings, repositories and prjconf from `base`.
    pub fn create_project(&self, target: &str, base: Option<&str>) -> Result<()> {
        let mut meta = format!("<project name=\"{}\"><title></title><description></description><person role=\"maintainer\" userid=\"{}\"/>", xml_escape(target), xml_escape(self.user));
        if let Some(src) = base {
            if !self.exists(src, None)? {
                return Err(Error::Obs(format!("base project: {src} not exists")));
            }
            let src_meta =
                self.expect("GET", &format!("/source/{}/_meta", enc(src)), Body::None)?;
            let doc = parse(&src_meta)?;
            for tag in ["debuginfo", "build", "useforbuild", "publish"] {
                if let Some(n) = doc.root_element().children().find(|n| n.has_tag_name(tag)) {
                    meta.push_str(&src_meta[n.range()]);
                }
            }
            for (name, archs) in self.repos(src)? {
                let _ = write!(
                    meta,
                    "<repository name=\"{}\"><path project=\"{}\" repository=\"{}\" />",
                    xml_escape(&name),
                    xml_escape(src),
                    xml_escape(&name)
                );
                for a in archs {
                    let _ = writeln!(meta, "<arch>{}</arch>", xml_escape(&a));
                }
                meta.push_str("</repository>\n");
            }
        } else {
            crate::log::warning("no project repos in target project, please add repos from OBS webUI manually, or specify base project with -B <base_prj>, then gbs can help to set repos using the settings of the specified base project.");
        }
        meta.push_str("</project>\n");
        self.expect(
            "PUT",
            &format!("/source/{}/_meta", enc(target)),
            Body::Text(&meta),
        )?;
        if let Some(src) = base {
            let conf = self.expect("GET", &format!("/source/{}/_config", enc(src)), Body::None)?;
            self.expect(
                "PUT",
                &format!("/source/{}/_config", enc(target)),
                Body::Text(&conf),
            )?;
        }
        Ok(())
    }

    pub fn create_package(&self, prj: &str, pkg: &str) -> Result<()> {
        let meta = format!(
            "<package project=\"{}\" name=\"{}\"><title/><description/></package>",
            xml_escape(prj),
            xml_escape(pkg)
        );
        self.expect(
            "PUT",
            &format!("/source/{}/{}/_meta", enc(prj), enc(pkg)),
            Body::Text(&meta),
        )?;
        Ok(())
    }

    /// The subset of `paths` that is new or differs from the server's copy.
    pub fn changed(&self, prj: &str, pkg: &str, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
        let list = self.expect(
            "GET",
            &format!("/source/{}/{}?expand=1", enc(prj), enc(pkg)),
            Body::None,
        )?;
        let doc = parse(&list)?;
        let remote: BTreeMap<&str, &str> = doc
            .descendants()
            .filter(|n| n.has_tag_name("entry"))
            .filter_map(|n| Some((n.attribute("name")?, n.attribute("md5")?)))
            .collect();
        let mut out = Vec::new();
        for p in paths {
            let name = p.file_name().map(crate::util::s).unwrap_or_default();
            if remote.get(name.as_str()).copied() != Some(md5_file(p)?.as_str()) {
                out.push(p.clone());
            }
        }
        Ok(out)
    }

    /// Commits `all` as the package content, uploading only the files in `upload`.
    pub fn commit(
        &self,
        prj: &str,
        pkg: &str,
        all: &[PathBuf],
        upload: &[PathBuf],
        message: &str,
    ) -> Result<()> {
        let mut xml = String::from("<directory>");
        for p in all {
            let name = p.file_name().map(crate::util::s).unwrap_or_default();
            let _ = write!(
                xml,
                "<entry name=\"{}\" md5=\"{}\"/>",
                xml_escape(&name),
                md5_file(p)?
            );
        }
        xml.push_str("</directory>");
        let base = format!("/source/{}/{}", enc(prj), enc(pkg));
        let url = format!(
            "{base}?cmd=commitfilelist&user={}&comment={}&keeplink=1",
            enc(self.user),
            enc(message)
        );
        self.expect("POST", &url, Body::Text(&xml))?;
        for p in upload {
            let name = p.file_name().map(crate::util::s).unwrap_or_default();
            self.expect(
                "PUT",
                &format!("{base}/{}?rev=repository", enc(&name)),
                Body::File(p),
            )?;
        }
        self.expect("POST", &url, Body::Text(&xml))?;
        Ok(())
    }

    pub fn rebuild(&self, prj: &str, pkg: &str, arch: Option<&str>) -> Result<()> {
        let mut path = format!("/build/{}?cmd=rebuild&package={}", enc(prj), enc(pkg));
        if let Some(a) = arch {
            let _ = write!(path, "&arch={}", enc(a));
        }
        self.expect("POST", &path, Body::None)?;
        Ok(())
    }

    pub fn results(&self, prj: &str, pkg: &str) -> Result<Results> {
        let text = self.expect(
            "GET",
            &format!("/build/{}/_result?package={}", enc(prj), enc(pkg)),
            Body::None,
        )?;
        let doc = parse(&text)?;
        let mut out = Results::new();
        for r in doc.descendants().filter(|n| n.has_tag_name("result")) {
            let (Some(repo), Some(arch)) = (r.attribute("repository"), r.attribute("arch")) else {
                continue;
            };
            let code = r
                .descendants()
                .find(|n| n.has_tag_name("status"))
                .and_then(|n| n.attribute("code"))
                .unwrap_or("");
            out.entry(repo.to_string())
                .or_default()
                .insert(arch.to_string(), code.to_string());
        }
        Ok(out)
    }

    pub fn buildlog(&self, prj: &str, pkg: &str, repo: &str, arch: &str) -> Result<String> {
        let raw = self.expect(
            "GET",
            &format!(
                "/build/{}/{}/{}/{}/_log?nostream=1&start=0",
                enc(prj),
                enc(repo),
                enc(arch),
                enc(pkg)
            ),
            Body::None,
        )?;
        Ok(raw
            .chars()
            .filter(|c| !c.is_ascii_control() || *c == '\n')
            .collect())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records calls and answers from a table of (method + path prefix, reply).
    pub struct Fake {
        pub calls: RefCell<Vec<String>>,
        pub replies: Vec<(&'static str, Option<&'static str>)>,
    }
    impl Transport for Fake {
        fn call(&self, method: &str, path: &str, body: Body) -> Result<Reply> {
            let b = match body {
                Body::None => String::new(),
                Body::Text(t) => t.to_string(),
                Body::File(f) => format!("@{}", f.display()),
            };
            let line = format!("{method} {path} {b}");
            self.calls.borrow_mut().push(line.clone());
            match self.replies.iter().find(|(k, _)| line.starts_with(k)) {
                Some((_, Some(r))) => Ok(Reply::Ok(r.to_string())),
                Some((_, None)) => Ok(Reply::NotFound),
                None => Ok(Reply::Ok(String::new())),
            }
        }
    }
    fn fake(replies: Vec<(&'static str, Option<&'static str>)>) -> Fake {
        Fake {
            calls: RefCell::new(vec![]),
            replies,
        }
    }

    #[test]
    fn project_is_cloned_from_base() {
        let f = fake(vec![
            ("GET /source/Base/_meta", Some("<project><publish><disable/></publish><repository name=\"std\"><arch>armv7l</arch></repository></project>")),
            ("GET /source/Base/_config", Some("Macros:")),
        ]);
        Api { t: &f, user: "me" }
            .create_project("home:me:gbs", Some("Base"))
            .unwrap();
        let calls = f.calls.borrow().join("\n");
        assert!(calls.contains("PUT /source/home:me:gbs/_meta"));
        assert!(calls.contains("<publish><disable/></publish>"));
        assert!(calls.contains("<arch>armv7l</arch>"));
        assert!(calls.contains("PUT /source/home:me:gbs/_config Macros:"));
    }
    #[test]
    fn missing_base_project() {
        let f = fake(vec![("GET /source/Nope/_meta", None)]);
        assert!(Api { t: &f, user: "me" }
            .create_project("t", Some("Nope"))
            .is_err());
        assert!(!f.calls.borrow().iter().any(|c| c.starts_with("PUT")));
    }
    #[test]
    fn only_changed_files_are_uploaded() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&a, "hello").unwrap();
        std::fs::write(&b, "new").unwrap();
        let f = fake(vec![("GET /source/p/k?expand=1", Some("<directory><entry name=\"a\" md5=\"5d41402abc4b2a76b9719d911017c592\"/></directory>"))]);
        let api = Api { t: &f, user: "me" };
        let changed = api.changed("p", "k", &[a.clone(), b.clone()]).unwrap();
        assert_eq!(changed, std::slice::from_ref(&b));
        api.commit("p", "k", &[a, b], &changed, "fix: a & b")
            .unwrap();
        let calls = f.calls.borrow();
        assert_eq!(calls.iter().filter(|c| c.starts_with("PUT")).count(), 1);
        assert!(calls
            .iter()
            .any(|c| c.contains("comment=fix:%20a%20%26%20b")));
    }
    #[test]
    fn results_and_log() {
        let f = fake(vec![
            ("GET /build/p/_result", Some("<resultlist><result repository=\"std\" arch=\"armv7l\"><status package=\"k\" code=\"succeeded\"/></result></resultlist>")),
            ("GET /build/p/std/armv7l/k/_log", Some("ok\x07\nline")),
        ]);
        let api = Api { t: &f, user: "me" };
        assert_eq!(api.results("p", "k").unwrap()["std"]["armv7l"], "succeeded");
        assert_eq!(api.buildlog("p", "k", "std", "armv7l").unwrap(), "ok\nline");
    }
    #[test]
    fn rebuild_path() {
        let f = fake(vec![]);
        Api { t: &f, user: "me" }
            .rebuild("p", "k", Some("i586"))
            .unwrap();
        assert_eq!(
            f.calls.borrow()[0],
            "POST /build/p?cmd=rebuild&package=k&arch=i586 "
        );
    }
}
