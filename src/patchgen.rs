//! Patch generation like git-buildpackage-rpm's patch export: one patch per
//! commit between the upstream tag and the exported commit.
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use regex::Regex;
use std::path::Path;
use std::process::Command;

/// Longest subject / From line that Python's email package would not fold.
const MAX_HEADER: usize = 60;

/// What gbp reads of one commit.
#[derive(Debug, Clone)]
pub struct Info {
    pub id: String,
    pub name: String,
    pub email: String,
    pub ts: i64,
    pub tz: String,
    pub subject: String,
    pub patchname: String,
    pub body: String,
    pub files: Vec<String>,
}

/// Reads the commit data the way gbp does.
///
/// # Errors
/// Fails if git cannot show the commit.
pub fn commit_info(repo: &Repo, id: &str) -> Result<Info> {
    let out = repo.out(&[
        "show",
        "--pretty=format:%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd%x00%s%x00%f%x00%b%x00",
        "-z",
        "--date=raw",
        "--no-renames",
        "--name-status",
        id,
    ])?;
    let f: Vec<&str> = out.split('\0').collect();
    if f.len() < 9 {
        return gbs(format!("can't read commit {id}"));
    }
    let (ts, tz) = f[2].trim().split_once(' ').unwrap_or((f[2], "+0000"));
    let mut rest = f[9..].iter().peekable();
    if rest.peek().is_some_and(|s| s.is_empty()) {
        rest.next();
    }
    let mut files = Vec::new();
    while let (Some(st), Some(path)) = (rest.next(), rest.next()) {
        if st.is_empty() {
            break;
        }
        files.push((*path).to_string());
    }
    Ok(Info {
        id: id.to_string(),
        name: f[0].trim().into(),
        email: f[1].trim().into(),
        ts: ts.parse().unwrap_or(0),
        tz: tz.into(),
        subject: f[6].into(),
        patchname: f[7].into(),
        body: f[8].into(),
        files,
    })
}

/// Why the commits cannot be handled here, if they cannot.
pub fn unsupported(i: &Info) -> Option<String> {
    let plain = |s: &str| s.is_ascii();
    if !(plain(&i.name) && plain(&i.email) && plain(&i.subject) && plain(&i.body)) {
        return Some(format!("commit {} has non-ASCII text", i.id));
    }
    if i.subject.len() > MAX_HEADER || i.name.len() + i.email.len() > MAX_HEADER {
        return Some(format!("commit {} has a long header line", i.id));
    }
    let cmd = Regex::new(r"(?mi)^gbp-rpm:").expect("static regex");
    cmd.is_match(&i.body)
        .then(|| format!("commit {} has gbp-rpm commands", i.id))
}

/// Commits of `start..end`, oldest first, or the reason to leave it to gbp.
///
/// # Errors
/// Fails if git fails.
pub fn plan(repo: &Repo, start: &str, end: &str) -> Result<std::result::Result<Vec<Info>, String>> {
    let range = format!("{start}..{end}");
    let merges = repo.out(&["log", "--pretty=format:%H", "--merges", &range])?;
    if !merges.trim().is_empty() {
        return Ok(Err("merge commits in the history".into()));
    }
    let log = repo.out(&["log", "--pretty=format:%H", &range])?;
    let mut infos = Vec::new();
    for id in log.lines().rev() {
        let info = commit_info(repo, id)?;
        if let Some(why) = unsupported(&info) {
            return Ok(Err(why));
        }
        infos.push(info);
    }
    Ok(Ok(infos))
}

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Formats like `%a, %-d %b %Y %H:%M:%S %z` in the author's time zone.
pub fn format_date(ts: i64, tz: &str) -> String {
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let digits: i64 = tz.trim_start_matches(['+', '-']).parse().unwrap_or(0);
    let offset = sign * ((digits / 100) * 3600 + (digits % 100) * 60);
    let local = ts + offset;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m - 1) as usize];
    format!(
        "{wd}, {d} {mon} {y} {:02}:{:02}:{:02} {tz}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn diff(repo: &Repo, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .args([
            "diff",
            "-p",
            "--no-ext-diff",
            "--stat=80",
            "--summary",
            "--text",
            "--ignore-submodules",
        ])
        .args(args)
        .current_dir(&repo.path)
        .output()
        .map_err(|e| Error::Gbs(format!("failed to run git: {e}")))?;
    if !out.status.success() {
        return gbs(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn header_text(i: &Info) -> String {
    let name = if Regex::new(r"[,.@()\[\]\\:;]")
        .expect("static regex")
        .is_match(&i.name)
    {
        format!("\"{}\"", i.name)
    } else {
        i.name.clone()
    };
    let mut text = format!(
        "From: {name} <{}>\nDate: {}\nSubject: {}\n\n",
        i.email,
        format_date(i.ts, &i.tz),
        i.subject
    );
    if !i.body.is_empty() {
        text.push_str(i.body.trim_end());
        text.push('\n');
    }
    text
}

/// Writes the patch of one commit; returns its file name, or `None` for an empty diff.
///
/// # Errors
/// Fails on git or I/O errors.
pub fn format_patch(
    repo: &Repo,
    outdir: &Path,
    info: &Info,
    series: &mut Vec<String>,
    exclude: &Regex,
) -> Result<Option<String>> {
    let num = format!("{:04}-", series.len() + 1);
    let maxlen = 63 - num.len() - ".patch".len();
    let mut base: String = info.patchname.chars().take(maxlen).collect();
    if series.contains(&format!("{num}{base}.patch")) {
        let pre = format!("-{}", series.len());
        base = base.chars().take(maxlen - pre.len()).collect::<String>() + &pre;
    }
    let name = format!("{num}{base}.patch");
    let paths: Vec<&str> = info
        .files
        .iter()
        .map(String::as_str)
        .filter(|f| !exclude.is_match(f))
        .collect();
    if paths.is_empty() {
        return Ok(None);
    }
    let range = format!("{}^!", info.id);
    let mut args = vec![range.as_str(), "--"];
    args.extend(paths);
    let body = diff(repo, &args)?;
    if body.is_empty() {
        return Ok(None);
    }
    let mut data = header_text(info).into_bytes();
    data.extend_from_slice(b"---\n");
    data.extend_from_slice(&body);
    let path = outdir.join(&name);
    std::fs::write(&path, data).map_err(|e| Error::Gbs(format!("{}: {e}", path.display())))?;
    series.push(name.clone());
    Ok(Some(name))
}

/// Writes all patches and gzips those above `compress` bytes (0 = never).
///
/// # Errors
/// Fails on git or I/O errors.
pub fn write_all(
    repo: &Repo,
    outdir: &Path,
    infos: &[Info],
    exclude: &str,
    compress: u64,
) -> Result<Vec<String>> {
    let re = Regex::new(&format!("^(?:{exclude})"))
        .map_err(|e| Error::Gbs(format!("bad patch-export-ignore-path: {e}")))?;
    let mut series = Vec::new();
    for info in infos {
        format_patch(repo, outdir, info, &mut series, &re)?;
    }
    for name in &mut series {
        let path = outdir.join(&*name);
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        if compress > 0 && size > compress {
            let st = Command::new("gzip").arg("-n").arg(&path).status();
            if !st.is_ok_and(|s| s.success()) {
                return gbs(format!("failed to compress {name}"));
            }
            name.push_str(".gz");
        }
    }
    Ok(series)
}

#[cfg(test)]
mod tests {
    use super::format_date;

    #[test]
    fn dates_follow_the_author_time_zone() {
        assert_eq!(format_date(0, "+0000"), "Thu, 1 Jan 1970 00:00:00 +0000");
        assert_eq!(
            format_date(1_766_000_000, "+0900"),
            "Thu, 18 Dec 2025 04:33:20 +0900"
        );
        assert_eq!(
            format_date(86_399, "-0130"),
            "Thu, 1 Jan 1970 22:29:59 -0130"
        );
    }
}
