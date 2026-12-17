//! Port of `Build::Rpmmd` (repomd.xml and primary.xml reading) and the
//! `createrepomddeps` tool, which turns repository metadata into the
//! `.repo.cache` text depanneur consumes.
use super::xml::{walk, Event};
use md5::{Digest, Md5};
use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

/// One `<data>` entry of repomd.xml.
#[derive(Debug, Clone, PartialEq)]
pub struct RepomdData {
    pub kind: String,
    pub location: Option<String>,
    pub size: Option<String>,
}

/// A package from primary.xml; only what `writedeps` and the builder read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrimaryPkg {
    /// Preset `mtime/size/inode` id (`createdirdeps`); derived when absent.
    pub id: Option<String>,
    pub name: Option<String>,
    pub arch: Option<String>,
    pub epoch: Option<String>,
    pub version: Option<String>,
    pub release: Option<String>,
    pub location: Option<String>,
    pub buildtime: Option<String>,
    pub filetime: Option<String>,
    /// Source package name (`rpm:sourcerpm` without version and arch).
    pub source: Option<String>,
    pub provides: Option<Vec<String>>,
    pub requires: Option<Vec<String>>,
    pub conflicts: Option<Vec<String>>,
    pub obsoletes: Option<Vec<String>>,
    pub recommends: Option<Vec<String>>,
    pub supplements: Option<Vec<String>>,
}

fn attr<'a>(a: &'a [(String, String)], k: &str) -> Option<&'a str> {
    a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

/// Perl truthiness of an optional attribute: absent, "" and "0" are false.
fn attr_true<'a>(a: &'a [(String, String)], k: &str) -> Option<&'a str> {
    attr(a, k).filter(|v| !v.is_empty() && *v != "0")
}

/// Parses repomd.xml text (`Build::Rpmmd::parse_repomd`).
///
/// # Errors
/// Reports malformed XML.
pub fn parse_repomd(doc: &str) -> Result<Vec<RepomdData>, String> {
    let mut out = Vec::new();
    let mut path: Vec<&str> = Vec::new();
    let mut cur: Option<RepomdData> = None;
    let mut text: Option<String> = None;
    walk(doc, |ev| match ev {
        Event::Start(el, a) => {
            let known = match (path.as_slice(), el) {
                ([], "repomd") => true,
                (["repomd"], "data") => {
                    cur = Some(RepomdData {
                        kind: attr(&a, "type").unwrap_or("").to_string(),
                        location: None,
                        size: None,
                    });
                    true
                }
                (["repomd", "data"], "location") => {
                    if let Some(c) = cur.as_mut() {
                        c.location = attr(&a, "href").map(str::to_string);
                    }
                    true
                }
                (["repomd", "data"], "size") => {
                    text = Some(String::new());
                    true
                }
                (["repomd", "data"], "checksum") => true,
                _ => false,
            };
            if known {
                path.push(el);
            }
        }
        Event::End(el) => {
            if path.last() == Some(&el) {
                if el == "size" {
                    if let (Some(c), Some(t)) = (cur.as_mut(), text.take()) {
                        c.size = Some(t);
                    }
                }
                if el == "data" {
                    out.extend(cur.take());
                }
                path.pop();
            }
        }
        Event::Text(t) => {
            if let (Some(buf), Some("size")) = (text.as_mut(), path.last().copied()) {
                buf.push_str(&t);
            }
        }
    })?;
    Ok(out)
}

#[derive(Clone, Copy, PartialEq)]
enum Node {
    Metadata,
    Package,
    Text(TextField),
    Version,
    Time,
    Location,
    Format,
    DepList(DepKind),
    Entry(DepKind),
    Checksum,
}

#[derive(Clone, Copy, PartialEq)]
enum TextField {
    Name,
    Arch,
    SourceRpm,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum DepKind {
    Provides,
    Requires,
    Conflicts,
    Recommends,
    Supplements,
    Obsoletes,
    Ignored,
}

fn child(parent: Option<Node>, el: &str) -> Option<Node> {
    let dep = |k| Some(Node::DepList(k));
    match (parent, el) {
        (None, "metadata") => Some(Node::Metadata),
        (Some(Node::Metadata), "package") => Some(Node::Package),
        (Some(Node::Package), "name") => Some(Node::Text(TextField::Name)),
        (Some(Node::Package), "arch") => Some(Node::Text(TextField::Arch)),
        (Some(Node::Package), "version") => Some(Node::Version),
        (Some(Node::Package), "checksum") => Some(Node::Checksum),
        (Some(Node::Package), "time") => Some(Node::Time),
        (Some(Node::Package), "location") => Some(Node::Location),
        (Some(Node::Package), "format") => Some(Node::Format),
        (Some(Node::Format), "rpm:provides") => dep(DepKind::Provides),
        (Some(Node::Format), "rpm:requires") => dep(DepKind::Requires),
        (Some(Node::Format), "rpm:conflicts") => dep(DepKind::Conflicts),
        (Some(Node::Format), "rpm:recommends") => dep(DepKind::Recommends),
        (Some(Node::Format), "rpm:supplements") => dep(DepKind::Supplements),
        (Some(Node::Format), "rpm:obsoletes") => dep(DepKind::Obsoletes),
        (Some(Node::Format), "rpm:suggests" | "rpm:enhances") => dep(DepKind::Ignored),
        (Some(Node::Format), "rpm:buildhost") => Some(Node::Text(TextField::Other)),
        (Some(Node::Format), "rpm:sourcerpm") => Some(Node::Text(TextField::SourceRpm)),
        (Some(Node::DepList(k)), "rpm:entry") => Some(Node::Entry(k)),
        _ => None,
    }
}

fn flag_text(f: &str) -> Option<&'static str> {
    Some(match f {
        "EQ" => "=",
        "LE" => "<=",
        "GE" => ">=",
        "GT" => ">",
        "LT" => "<",
        "NE" => "!=",
        _ => return None,
    })
}

fn add_dep(pkg: &mut PrimaryPkg, kind: DepKind, a: &[(String, String)]) {
    let Some(name) = attr(a, "name") else { return };
    if name.starts_with("rpmlib(") {
        return;
    }
    let mut dep = name.to_string();
    if let Some(flags) = attr(a, "flags") {
        let mut evr = attr(a, "ver").unwrap_or("").to_string();
        if let Some(e) = attr_true(a, "epoch") {
            evr = format!("{e}:{evr}");
        }
        if let Some(r) = attr(a, "rel") {
            evr = format!("{evr}-{r}");
        }
        let _ = write!(dep, " {} {evr}", flag_text(flags).unwrap_or(""));
    }
    let list = match kind {
        DepKind::Provides => &mut pkg.provides,
        DepKind::Requires => &mut pkg.requires,
        DepKind::Conflicts => &mut pkg.conflicts,
        DepKind::Recommends => &mut pkg.recommends,
        DepKind::Supplements => &mut pkg.supplements,
        DepKind::Obsoletes => &mut pkg.obsoletes,
        DepKind::Ignored => return,
    };
    list.get_or_insert_with(Vec::new).push(dep);
}

fn finish(pkg: &mut PrimaryPkg, selfprovides: bool) {
    if !selfprovides {
        return;
    }
    let (Some(name), Some(version)) = (pkg.name.clone(), pkg.version.clone()) else {
        return;
    };
    let arch = pkg.arch.as_deref().unwrap_or("");
    if arch == "src" || arch == "nosrc" {
        return;
    }
    let mut evr = version;
    if let Some(e) = pkg.epoch.as_deref().filter(|e| !e.is_empty() && *e != "0") {
        evr = format!("{e}:{evr}");
    }
    if let Some(r) = &pkg.release {
        evr = format!("{evr}-{r}");
    }
    let s = format!("{name} = {evr}");
    let list = pkg.provides.get_or_insert_with(Vec::new);
    if !list.contains(&s) {
        list.push(s);
    }
}

/// Strips `-ver-rel.arch.rpm` from a source rpm file name.
fn source_name(s: &str) -> String {
    let strip = |s: &str, ch: char| s.rfind(ch).map(|p| s[..p].to_string());
    if let Some(body) = s.strip_suffix(".rpm") {
        if let Some(b) = strip(body, '.')
            .and_then(|b| strip(&b, '-'))
            .and_then(|b| strip(&b, '-'))
        {
            return b;
        }
    }
    s.to_string()
}

/// Parses primary.xml text and hands each package to `sink`
/// (`Build::Rpmmd::parse`; `selfprovides` is the `addselfprovides` option).
///
/// # Errors
/// Reports malformed XML.
pub fn parse_primary(
    doc: &str,
    selfprovides: bool,
    mut sink: impl FnMut(PrimaryPkg),
) -> Result<(), String> {
    let mut path: Vec<Node> = Vec::new();
    let mut cur: Option<PrimaryPkg> = None;
    let mut text: Option<String> = None;
    walk(doc, |ev| match ev {
        Event::Start(el, a) => {
            let Some(node) = child(path.last().copied(), el) else {
                return;
            };
            match node {
                Node::Package => cur = Some(PrimaryPkg::default()),
                Node::Text(_) => text = Some(String::new()),
                Node::Version => {
                    if let Some(p) = cur.as_mut() {
                        p.epoch = attr_true(&a, "epoch").map(str::to_string);
                        p.version = attr(&a, "ver").map(str::to_string);
                        p.release = attr(&a, "rel").map(str::to_string);
                    }
                }
                Node::Time => {
                    if let Some(p) = cur.as_mut() {
                        p.filetime = attr_true(&a, "file").map(str::to_string);
                        p.buildtime = attr_true(&a, "build").map(str::to_string);
                    }
                }
                Node::Location => {
                    if let Some(p) = cur.as_mut() {
                        p.location = attr(&a, "href").map(str::to_string);
                    }
                }
                Node::Entry(k) => {
                    if let Some(p) = cur.as_mut() {
                        add_dep(p, k, &a);
                    }
                }
                _ => {}
            }
            path.push(node);
        }
        Event::End(el) => {
            let Some(node) = path.last().copied() else {
                return;
            };
            let matches = match node {
                Node::Metadata => el == "metadata",
                Node::Package => el == "package",
                Node::Text(TextField::Name) => el == "name",
                Node::Text(TextField::Arch) => el == "arch",
                Node::Text(TextField::SourceRpm) => el == "rpm:sourcerpm",
                Node::Text(TextField::Other) => el == "rpm:buildhost",
                Node::Version => el == "version",
                Node::Time => el == "time",
                Node::Location => el == "location",
                Node::Format => el == "format",
                Node::Checksum => el == "checksum",
                Node::DepList(_) => el.starts_with("rpm:") && el != "rpm:entry",
                Node::Entry(_) => el == "rpm:entry",
            };
            if !matches {
                return;
            }
            match node {
                Node::Text(f) => {
                    let t = text.take();
                    if let (Some(p), Some(t)) = (cur.as_mut(), t) {
                        match f {
                            TextField::Name => p.name = Some(t),
                            TextField::Arch => p.arch = Some(t),
                            TextField::SourceRpm => p.source = Some(source_name(&t)),
                            TextField::Other => {}
                        }
                    }
                }
                Node::Package => {
                    if let Some(mut p) = cur.take() {
                        finish(&mut p, selfprovides);
                        sink(p);
                    }
                }
                _ => {}
            }
            path.pop();
        }
        Event::Text(t) => {
            if let (Some(buf), Some(Node::Text(_))) = (text.as_mut(), path.last().copied()) {
                buf.push_str(&t);
            }
        }
    })
}

/// `Build::getbuildid`.
fn buildid(p: &PrimaryPkg) -> String {
    let mut evr = p.version.clone().unwrap_or_default();
    if let Some(e) = p.epoch.as_deref().filter(|e| !e.is_empty() && *e != "0") {
        evr = format!("{e}:{evr}");
    }
    if let Some(r) = &p.release {
        evr = format!("{evr}-{r}");
    }
    let bt = p.buildtime.as_deref().unwrap_or("0");
    let arch = p
        .arch
        .as_deref()
        .map(|a| format!("-{a}"))
        .unwrap_or_default();
    format!("{}-{evr} {bt}{arch}", p.name.as_deref().unwrap_or(""))
}

/// `Build::writedeps` for a package without a preset id.
pub fn write_deps(out: &mut String, p: &PrimaryPkg, baseurl: &str) {
    let (Some(name), Some(arch)) = (&p.name, &p.arch) else {
        return;
    };
    if arch == "src" || arch == "nosrc" {
        return;
    }
    let id = match p.id.as_deref().filter(|i| !i.is_empty() && *i != "0") {
        Some(i) => format!("{name}.{arch}-{i}: "),
        None => format!(
            "{name}.{arch}-{}/{}/0: ",
            p.buildtime.as_deref().unwrap_or("0"),
            p.filetime.as_deref().unwrap_or("0")
        ),
    };
    let join = |v: &Option<Vec<String>>| v.as_ref().map(|v| v.join(" "));
    let _ = writeln!(
        out,
        "F:{id}{baseurl}{}",
        p.location.as_deref().unwrap_or("")
    );
    let _ = writeln!(out, "P:{id}{}", join(&p.provides).unwrap_or_default());
    for (tag, v) in [
        ('R', &p.requires),
        ('C', &p.conflicts),
        ('O', &p.obsoletes),
        ('r', &p.recommends),
        ('s', &p.supplements),
    ] {
        if let Some(j) = join(v) {
            let _ = writeln!(out, "{tag}:{id}{j}");
        }
    }
    let _ = writeln!(out, "I:{id}{}", buildid(p));
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let mut text = String::new();
    if path.extension().is_some_and(|e| e == "gz") {
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut text)?;
    } else {
        text = String::from_utf8_lossy(&bytes).into_owned();
    }
    Ok(text)
}

/// Hides `user:password@` for messages (`hide_passwd`).
fn hide_passwd(url: &str) -> String {
    match url.find("://") {
        Some(p) => match url[p + 3..].find('@') {
            Some(at) if !url[p + 3..p + 3 + at].contains('/') => {
                format!("{}{}", &url[..p + 3], &url[p + 4 + at..])
            }
            _ => url.to_string(),
        },
        None => url.to_string(),
    }
}

/// Fetches repository files into the cache (the `download` helper).
pub trait Fetcher {
    /// Downloads `url` into directory `dir`, keeping the file name.
    ///
    /// # Errors
    /// Describes the failure.
    fn download(&self, dir: &Path, url: &str) -> Result<(), String>;
}

/// Downloads with curl through the shared HTTP helper, via a `.tmp` file
/// that is renamed on success like the `download` script does.
pub struct CurlFetcher;

impl Fetcher for CurlFetcher {
    fn download(&self, dir: &Path, url: &str) -> Result<(), String> {
        let u = crate::safe_url::SafeUrl::new(url, None, None)?;
        let name = url.rsplit('/').next().unwrap_or("");
        let (dest, tmp) = (dir.join(name), dir.join(format!("{name}.tmp")));
        let _ = std::fs::remove_file(&tmp);
        match crate::http::grab(&u, &tmp, false) {
            Ok(true) => std::fs::rename(&tmp, &dest).map_err(|e| e.to_string()),
            Ok(false) => Err(format!("{url}: not found")),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn is_remote(url: &str) -> bool {
    ["http://", "https://", "ftp://", "ftps://"]
        .iter()
        .any(|p| url.starts_with(p))
}

/// `createrepomddeps URL_OR_DIR`: the `.repo.cache` records of one repository.
///
/// # Errors
/// Fails with the message the Perl tool dies with.
pub fn createrepomddeps(
    url: &str,
    cachedir: &Path,
    fetcher: &dyn Fetcher,
) -> Result<String, String> {
    let mut baseurl = url.to_string();
    let mut dir = if is_remote(url) {
        let d = format!("{}/{}/", cachedir.display(), md5_hex(url));
        if !baseurl.ends_with('/') {
            baseurl.push('/');
        }
        std::fs::create_dir_all(format!("{d}repodata")).map_err(|e| format!("{d}repodata: {e}"))?;
        // Like the original, a failed repomd.xml download is only noticed below.
        let _ = fetcher.download(
            Path::new(&format!("{d}repodata")),
            &format!("{baseurl}repodata/repomd.xml"),
        );
        d
    } else {
        url.to_string()
    };
    if !dir.ends_with('/') {
        dir.push('/');
    }
    if !baseurl.ends_with('/') {
        baseurl.push('/');
    }
    let repomd = format!("{dir}repodata/repomd.xml");
    if std::fs::metadata(&repomd).map_or(true, |m| m.len() == 0) {
        return Err(format!(
            "repo {} does not contain a repomd.xml file\n",
            hide_passwd(url)
        ));
    }
    let doc = std::fs::read_to_string(&repomd).map_err(|e| format!("{repomd}: {e}"))?;
    let primaries: Vec<RepomdData> = parse_repomd(&doc)?
        .into_iter()
        .filter(|d| d.kind == "primary" && d.location.is_some())
        .collect();
    let mut out = String::new();
    for f in primaries {
        let u = format!("{dir}{}", f.location.as_deref().unwrap_or(""));
        let cached = match std::fs::metadata(&u) {
            Ok(m) => match &f.size {
                Some(s) => s.trim().parse::<u64>().ok() == Some(m.len()),
                None => has_md5_primary(&u),
            },
            Err(_) => false,
        };
        if !cached {
            if !is_remote(url) {
                return Err(format!("inconsistent repodata in {url}\n"));
            }
            let base = u.rsplit('/').next().unwrap_or("");
            fetcher
                .download(
                    Path::new(&format!("{dir}repodata/")),
                    &format!("{baseurl}repodata/{base}"),
                )
                .map_err(|_| "download failed\n".to_string())?;
        }
        let text = read_text(Path::new(&u)).map_err(|e| format!("Error opening {u}: {e}\n"))?;
        parse_primary(&text, true, |p| write_deps(&mut out, &p, &baseurl))?;
    }
    Ok(out)
}

/// `$u =~ /[0-9a-f]{32}-primary/`.
fn has_md5_primary(u: &str) -> bool {
    u.match_indices("-primary").any(|(i, _)| {
        i >= 32
            && u.as_bytes()[i - 32..i]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    })
}

/// Lower-case hex MD5, the cache directory name of a repository URL.
#[must_use]
pub fn md5_hex(s: &str) -> String {
    Md5::digest(s.as_bytes())
        .iter()
        .fold(String::new(), |mut h, b| {
            let _ = write!(h, "{b:02x}");
            h
        })
}
