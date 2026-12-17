//! Port of `Build::Rpm::query` and the `createdirdeps` tool: turns a
//! directory of rpm files into the `.repo.cache` text.
use super::repomd::{write_deps, PrimaryPkg};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Tag values of one rpm header.
#[derive(Debug, Clone)]
enum Val {
    Strs(Vec<String>),
    Ints(Vec<u32>),
}

const NAME: u32 = 1000;
const VERSION: u32 = 1001;
const RELEASE: u32 = 1002;
const EPOCH: u32 = 1003;
const BUILDTIME: u32 = 1006;
const ARCH: u32 = 1022;
const SOURCERPM: u32 = 1044;
const PROVIDENAME: u32 = 1047;
const REQUIREFLAGS: u32 = 1048;
const REQUIRENAME: u32 = 1049;
const REQUIREVERSION: u32 = 1050;
const NOSOURCE: u32 = 1051;
const NOPATCH: u32 = 1052;
const SOURCEPACKAGE: u32 = 1106;
const PROVIDEFLAGS: u32 = 1112;
const PROVIDEVERSION: u32 = 1113;
const CONFLICTFLAGS: u32 = 1053;
const CONFLICTNAME: u32 = 1054;
const CONFLICTVERSION: u32 = 1055;
const OBSOLETENAME: u32 = 1090;
const OBSOLETEFLAGS: u32 = 1114;
const OBSOLETEVERSION: u32 = 1115;
const OLDSUGGESTSNAME: u32 = 1156;
const OLDSUGGESTSVERSION: u32 = 1157;
const OLDSUGGESTSFLAGS: u32 = 1158;
const OLDENHANCESNAME: u32 = 1159;
const OLDENHANCESVERSION: u32 = 1160;
const OLDENHANCESFLAGS: u32 = 1161;
const RECOMMENDNAME: u32 = 5046;
const RECOMMENDVERSION: u32 = 5047;
const RECOMMENDFLAGS: u32 = 5048;
const SUPPLEMENTNAME: u32 = 5052;
const SUPPLEMENTVERSION: u32 = 5053;
const SUPPLEMENTFLAGS: u32 = 5054;

const WANTED: &[u32] = &[
    NAME,
    VERSION,
    RELEASE,
    EPOCH,
    BUILDTIME,
    ARCH,
    SOURCERPM,
    PROVIDENAME,
    PROVIDEFLAGS,
    PROVIDEVERSION,
    REQUIRENAME,
    REQUIREFLAGS,
    REQUIREVERSION,
    NOSOURCE,
    NOPATCH,
    SOURCEPACKAGE,
    CONFLICTNAME,
    CONFLICTFLAGS,
    CONFLICTVERSION,
    OBSOLETENAME,
    OBSOLETEFLAGS,
    OBSOLETEVERSION,
    OLDSUGGESTSNAME,
    OLDSUGGESTSFLAGS,
    OLDSUGGESTSVERSION,
    OLDENHANCESNAME,
    OLDENHANCESFLAGS,
    OLDENHANCESVERSION,
    RECOMMENDNAME,
    RECOMMENDFLAGS,
    RECOMMENDVERSION,
    SUPPLEMENTNAME,
    SUPPLEMENTFLAGS,
    SUPPLEMENTVERSION,
];

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Reads the tags of `WANTED` from the main header of an rpm (`rpmq`).
/// Returns `None` for anything `rpmq` would warn about as "Bad rpm".
fn rpmq(data: &[u8]) -> Option<(std::collections::HashMap<u32, Val>, bool)> {
    if be32(data, 0)? != 0xedab_eedb || u16::from_be_bytes([*data.get(78)?, *data.get(79)?]) != 5 {
        return None;
    }
    let binary = u16::from_be_bytes([*data.get(6)?, *data.get(7)?]) != 1;
    let mut pos = 96;
    // signature header: skipped, its data area is padded to 8 bytes
    if be32(data, pos)? != 0x8ead_e801 {
        return None;
    }
    let cnt = be32(data, pos + 8)? as usize;
    let cntdata = be32(data, pos + 12)? as usize;
    pos = pos.checked_add(16 + cnt.checked_mul(16)? + ((cntdata + 7) & !7))?;
    if be32(data, pos)? != 0x8ead_e801 {
        return None;
    }
    let cnt = be32(data, pos + 8)? as usize;
    let cntdata = be32(data, pos + 12)? as usize;
    let index = data.get(pos + 16..pos + 16 + cnt.checked_mul(16)?)?;
    let dstart = pos + 16 + cnt * 16;
    let area = data.get(dstart..dstart.checked_add(cntdata)?)?;
    let mut res = std::collections::HashMap::new();
    for e in index.as_chunks::<16>().0.iter() {
        let tag = be32(e, 0)?;
        if !WANTED.contains(&tag) {
            continue;
        }
        let ty = be32(e, 4)?;
        let off = be32(e, 8)? as usize;
        let count = be32(e, 12)? as usize;
        let v = match ty {
            0 => Val::Strs(vec![String::new()]),
            3 => Val::Ints(
                (0..count)
                    .map(|i| {
                        area.get(off + i * 2..off + i * 2 + 2)
                            .map(|s| u32::from(u16::from_be_bytes([s[0], s[1]])))
                    })
                    .collect::<Option<_>>()?,
            ),
            4 => Val::Ints(
                (0..count)
                    .map(|i| be32(area, off + i * 4))
                    .collect::<Option<_>>()?,
            ),
            6 => {
                let s = area.get(off..)?;
                let end = s.iter().position(|b| *b == 0).unwrap_or(s.len());
                Val::Strs(vec![String::from_utf8_lossy(&s[..end]).into_owned()])
            }
            8 | 9 => {
                let s = area.get(off..)?;
                let mut parts: Vec<String> = s
                    .split(|b| *b == 0)
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect();
                parts.truncate(count);
                Val::Strs(parts)
            }
            _ => continue,
        };
        res.insert(tag, v);
    }
    Some((res, binary))
}

fn strs(r: &std::collections::HashMap<u32, Val>, t: u32) -> Option<Vec<String>> {
    match r.get(&t)? {
        Val::Strs(v) => Some(v.clone()),
        Val::Ints(v) => Some(v.iter().map(u32::to_string).collect()),
    }
}

fn ints(r: &std::collections::HashMap<u32, Val>, t: u32) -> Vec<u32> {
    match r.get(&t) {
        Some(Val::Ints(v)) => v.clone(),
        _ => Vec::new(),
    }
}

/// `add_flagsvers`: appends `<=> version` to entries whose flags ask for it.
fn flagsvers(
    r: &std::collections::HashMap<u32, Val>,
    name: u32,
    flags: u32,
    vers: u32,
) -> Option<Vec<String>> {
    let mut names = strs(r, name)?;
    let flags = ints(r, flags);
    let vers = strs(r, vers).unwrap_or_default();
    for (i, n) in names.iter_mut().enumerate() {
        if let (Some(f), Some(v)) = (flags.get(i), vers.get(i)) {
            if f & 0xe != 0 {
                n.push(' ');
                if f & 2 != 0 {
                    n.push('<');
                }
                if f & 4 != 0 {
                    n.push('>');
                }
                if f & 8 != 0 {
                    n.push('=');
                }
                n.push(' ');
                n.push_str(v);
            }
        }
    }
    Some(names)
}

/// `filteroldweak`: the entries with the strong bit, when there are any.
fn old_strong(
    r: &std::collections::HashMap<u32, Val>,
    name: u32,
    flags: u32,
    vers: u32,
) -> Option<Vec<String>> {
    let names = flagsvers(r, name, flags, vers)?;
    let fl = ints(r, flags);
    let strong: Vec<String> = names
        .into_iter()
        .enumerate()
        .filter(|(i, _)| fl.get(*i).is_some_and(|f| f & 0x800_0000 != 0))
        .map(|(_, n)| n)
        .collect();
    (!strong.is_empty()).then_some(strong)
}

fn first(r: &std::collections::HashMap<u32, Val>, t: u32) -> Option<String> {
    strs(r, t).and_then(|v| v.into_iter().next())
}

/// `Build::Rpm::query` with the options `createdirdeps` uses
/// (`conflicts`, `weakdeps`, `evra`, `buildtime`).
///
/// Returns `None` when the file is not a usable rpm.
pub fn query_rpm(data: &[u8]) -> Option<PrimaryPkg> {
    let (r, binary) = rpmq(data)?;
    let name = first(&r, NAME)?;
    let mut src = first(&r, SOURCERPM);
    if binary && src.is_none() && ints(&r, SOURCEPACKAGE).is_empty() {
        src = Some("(none)".into());
    }
    let mut src = src.unwrap_or_default();
    // s/-[^-]*-[^-]*\.[^\.]*\.rpm//  (first match anywhere)
    if let Some(cut) = strip_srcrpm(&src) {
        src = cut;
    }
    let keep = |v: Vec<String>| -> Vec<String> {
        v.into_iter()
            .filter(|d| !d.starts_with("rpmlib(") && !d.starts_with('/'))
            .collect()
    };
    let mut provides =
        keep(flagsvers(&r, PROVIDENAME, PROVIDEFLAGS, PROVIDEVERSION).unwrap_or_default());
    let requires =
        keep(flagsvers(&r, REQUIRENAME, REQUIREFLAGS, REQUIREVERSION).unwrap_or_default());
    let version = first(&r, VERSION);
    let release = first(&r, RELEASE);
    let epoch_v = first(&r, EPOCH);
    let mut p = PrimaryPkg {
        name: Some(name.clone()),
        conflicts: flagsvers(&r, CONFLICTNAME, CONFLICTFLAGS, CONFLICTVERSION),
        obsoletes: flagsvers(&r, OBSOLETENAME, OBSOLETEFLAGS, OBSOLETEVERSION),
        recommends: flagsvers(&r, RECOMMENDNAME, RECOMMENDFLAGS, RECOMMENDVERSION),
        supplements: flagsvers(&r, SUPPLEMENTNAME, SUPPLEMENTFLAGS, SUPPLEMENTVERSION),
        ..PrimaryPkg::default()
    };
    if let Some(s) = old_strong(&r, OLDSUGGESTSNAME, OLDSUGGESTSFLAGS, OLDSUGGESTSVERSION) {
        p.recommends = Some(s);
    }
    if let Some(s) = old_strong(&r, OLDENHANCESNAME, OLDENHANCESFLAGS, OLDENHANCESVERSION) {
        p.supplements = Some(s);
    }
    // rpm3 compatibility: retrofit missing self provides
    if !src.is_empty() {
        let prefix = format!("{name} =");
        let n = provides.len();
        let have = provides.last().is_some_and(|l| l.starts_with(&prefix))
            || (n > 1 && provides[n - 2].starts_with(&prefix));
        if !have {
            let mut evr = format!(
                "{}-{}",
                version.clone().unwrap_or_default(),
                release.clone().unwrap_or_default()
            );
            if let Some(e) = epoch_v.as_deref().filter(|e| !e.is_empty() && *e != "0") {
                evr = format!("{e}:{evr}");
            }
            provides.push(format!("{name} = {evr}"));
        }
    }
    p.provides = Some(provides);
    p.requires = Some(requires);
    if !src.is_empty() {
        p.source = Some(if src == "(none)" {
            name.clone()
        } else {
            src.clone()
        });
    }
    let mut arch = first(&r, ARCH);
    if src.is_empty() {
        arch = Some(
            if r.contains_key(&NOSOURCE) || r.contains_key(&NOPATCH) {
                "nosrc"
            } else {
                "src"
            }
            .into(),
        );
    }
    p.version = version;
    p.release = release;
    p.arch = arch;
    if r.contains_key(&EPOCH) {
        p.epoch = epoch_v;
    }
    p.buildtime = ints(&r, BUILDTIME).first().map(u32::to_string);
    Some(p)
}

/// Removes the first `-V-R.arch.rpm` tail like the Perl substitution does.
fn strip_srcrpm(s: &str) -> Option<String> {
    let re = regex::Regex::new(r"-[^-]*-[^-]*\.[^.]*\.rpm").ok()?;
    let m = re.find(s)?;
    Some(format!("{}{}", &s[..m.start()], &s[m.end()..]))
}

fn is_rpm_candidate(name: &str) -> bool {
    name.ends_with(".rpm")
        && !name.ends_with("src.rpm")
        && !name.ends_with(".patch.rpm")
        && !name.ends_with(".delta.rpm")
}

fn is_other_package(name: &str) -> bool {
    name.ends_with(".deb") || name.ends_with(".pkg.tar.gz") || name.ends_with(".pkg.tar.xz")
}

/// Lists regular files below `dir` in `find -follow` order.
fn find_files(dir: &Path, shown: &str, out: &mut Vec<(String, std::fs::Metadata)>, depth: u32) {
    if depth > 40 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let shown_path = if shown.ends_with('/') {
            format!("{shown}{name}")
        } else {
            format!("{shown}/{name}")
        };
        let Ok(md) = std::fs::metadata(e.path()) else {
            continue;
        };
        if md.is_dir() {
            find_files(&e.path(), &shown_path, out, depth + 1);
        } else if md.is_file() {
            out.push((shown_path, md));
        }
    }
}

/// `createdirdeps DIR`.
///
/// # Errors
/// Reports directories holding package types that are not rpm; the caller
/// then lets the Perl tool handle them.
pub fn createdirdeps(dir: &str) -> Result<String, String> {
    let mut files = Vec::new();
    find_files(Path::new(dir), dir, &mut files, 0);
    let mut out = String::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (path, md) in files {
        let base = path.rsplit('/').next().unwrap_or(&path);
        if is_other_package(base) {
            return Err(format!("{path}: only rpm packages are supported"));
        }
        if !is_rpm_candidate(base) {
            continue;
        }
        let id = format!("{}/{}/{}", md.mtime(), md.len(), md.ino());
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Some(mut q) = query_rpm(&data) else {
            continue;
        };
        let (Some(name), Some(arch), Some(_)) = (&q.name, &q.arch, &q.version) else {
            continue;
        };
        let idx = format!("{name}.{arch}-{id}");
        if !seen.insert(idx) {
            continue;
        }
        q.id = Some(id);
        q.location = Some(path);
        write_deps(&mut out, &q, "");
    }
    Ok(out)
}
