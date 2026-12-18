//! In-process port of the subset of `git-rpm-ch` that `gbs changelog` uses.
//!
//! Only the happy path is handled here. Anything unusual (a gbp.conf, a spec
//! file used as changelog, a changelog header whose commit cannot be found,
//! unparsable sections, missing git identity, ...) is reported as
//! [`Outcome::Unsupported`] before anything is written, so the caller can run
//! the real `git-rpm-ch` instead and get its exact diagnostics.
use crate::error::{gbs, Result};
use crate::log;
use regex::Regex;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

/// What `gbs changelog` asked for (the options it passes to `git-rpm-ch`).
pub struct Options {
    /// Work tree root; also the working directory of gbp.
    pub repo: PathBuf,
    /// `--spec-file`.
    pub spec_file: String,
    /// `--changelog-file` (`CHANGES` or a path).
    pub changelog_file: String,
    /// `--editor-cmd`.
    pub editor_cmd: String,
    /// `--since`.
    pub since: Option<String>,
    /// `--all`.
    pub all: bool,
    /// `--message`.
    pub message: Option<String>,
}

/// Result of an attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The changelog was updated (and the editor ran).
    Done,
    /// Not handled in process; nothing was modified. Carries the reason.
    Unsupported(String),
}

const META_BTS: &str = "(Close|Closes|Fixes|Fix)";
const MAX_LINE: usize = 76;

macro_rules! unsupported {
    ($($t:tt)*) => {
        return Ok(Outcome::Unsupported(format!($($t)*)))
    };
}

/// Python's `str.splitlines()`.
fn splitlines(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => out.push(std::mem::take(&mut cur)),
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn git(repo: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn git_text(repo: &Path, args: &[&str]) -> Option<String> {
    git(repo, args).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A gbp config file only matters if it sets something for `DEFAULT` or
/// for this command (the distribution ships a template in /etc whose live
/// settings belong to other commands).
fn conf_has_settings(f: &Path, needles: &[&str]) -> bool {
    let Ok(text) = std::fs::read_to_string(f) else {
        return false;
    };
    let mut relevant = false;
    for l in text.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with(['#', ';']) {
            continue;
        }
        if let Some(sec) = l.strip_prefix('[').and_then(|s| s.split(']').next()) {
            relevant =
                sec.eq_ignore_ascii_case("DEFAULT") || needles.iter().any(|n| sec.contains(n));
        } else if relevant {
            return true;
        }
    }
    false
}

/// gbp reads these (or the files in `GBP_CONF_FILES`) for defaults;
/// honouring real settings is not ported.
/// True if a gbp config file sets something for `DEFAULT` or a section
/// whose name contains one of `needles`.
pub fn gbp_conf_has_settings(repo: &Path, needles: &[&str]) -> bool {
    if let Some(list) = std::env::var_os("GBP_CONF_FILES") {
        return std::env::split_paths(&list).any(|f| conf_has_settings(&f, needles));
    }
    let mut files = vec![
        PathBuf::from("/etc/git-buildpackage/gbp.conf"),
        repo.join(".gbp.conf"),
        repo.join("debian/gbp.conf"),
        repo.join(".git/gbp.conf"),
        repo.join("packaging/gbp.conf"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        files.push(Path::new(&home).join(".gbp.conf"));
    }
    files.iter().any(|f| conf_has_settings(f, needles))
}

type Lines = Rc<RefCell<Vec<String>>>;

/// One changelog entry; the text list is shared the way gbp shares it.
struct Entry(Lines);

impl Entry {
    fn new(text: Lines) -> Entry {
        // gbp strips trailing blank lines from the list it was given.
        {
            let mut t = text.borrow_mut();
            while t.last().is_some_and(|l| l.trim().is_empty()) {
                t.pop();
            }
        }
        Entry(text)
    }
    fn render(&self) -> String {
        self.0.borrow().iter().map(|l| format!("{l}\n")).collect()
    }
}

struct Section {
    header: String,
    entries: Vec<Entry>,
}

impl Section {
    fn render(&self) -> String {
        let mut s = self.header.clone();
        for e in &self.entries {
            s.push_str(&e.render());
        }
        s.push('\n');
        s
    }
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn days_in_month(y: i64, m: usize) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// Index into [`WEEKDAYS`] (Monday = 0), proleptic Gregorian.
fn weekday(y: i64, m: i64, d: i64) -> usize {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let k = y % 100;
    let j = y / 100;
    let h = (d + 13 * (m + 1) / 5 + k + k / 4 + j / 4 + 5 * j).rem_euclid(7);
    // h: 0 = Saturday
    ((h + 5) % 7) as usize
}

/// Re-formats a changelog header time the way `strptime`/`strftime` round trips it.
fn normalize_time(text: &str) -> Option<String> {
    let re = Regex::new(
        r"(?i)^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)\s+(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+(3[01]|[12][0-9]|0[1-9]|[1-9])\s+([0-9]{4})$",
    )
    .ok()?;
    let c = re.captures(text)?;
    let month = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(&c[2]))? + 1;
    let day: i64 = c[3].parse().ok()?;
    let year: i64 = c[4].parse().ok()?;
    if year < 1000 || day > days_in_month(year, month) {
        return None;
    }
    let wd = weekday(year, month as i64, day);
    Some(format!(
        "{} {} {:02} {}",
        WEEKDAYS[wd],
        MONTHS[month - 1],
        day,
        year
    ))
}

/// Splits a changelog into raw sections the way `raw_parse_string` does.
fn raw_sections(text: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in splitlines(text) {
        if line.starts_with('*') {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur = format!("{line}\n");
        } else if !cur.is_empty() {
            cur.push_str(&line);
            cur.push('\n');
        } else {
            return None; // "First line in changelog is invalid"
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

/// Parsed topmost section plus the revision recorded in its header.
struct Top {
    section: Section,
    revision: Option<String>,
}

fn parse_top(text: &str) -> Option<Top> {
    let split = Regex::new(r"(?ms)\A\*\s*(?P<ch_header>\S.*?)$\n(?P<ch_body>.*)").ok()?;
    let m = split.captures(text)?;
    let header = &m["ch_header"];
    let hsplit = Regex::new(r"(?m)\A(?P<ch_time>\S.*\s[0-9]{4})\s+(?P<ch_name>\S.*$)").ok()?;
    let h = hsplit.captures(header)?;
    let time = normalize_time(&h["ch_time"])?;
    let nsplit =
        Regex::new(r"\A(?P<name>[^<]*)\s+<(?P<email>[^>]+)>((\s*-)?\s+(?P<revision>\S+))?\z")
            .ok()?;
    let n = nsplit.captures(&h["ch_name"])?;
    let revision = n.name("revision").map(|r| r.as_str().to_string());
    let header = format!(
        "* {} {} <{}> {}\n",
        time,
        &n["name"],
        &n["email"],
        revision.as_deref().unwrap_or("None")
    );
    let default_author = n["name"].to_string();
    let body_name = Regex::new(r"\A\[(?P<name>.*)\]").ok()?;
    let mut entries: Vec<Entry> = Vec::new();
    // gbp appends the very same list again when a "[Author]" line is followed
    // by another entry, so entries share their line lists.
    let mut entry_text: Lines = Rc::new(RefCell::new(Vec::new()));
    let _ = default_author;
    for line in splitlines(&m["ch_body"]) {
        if body_name.is_match(&line) {
            if !entry_text.borrow().is_empty() {
                entries.push(Entry::new(entry_text.clone()));
            }
        } else if line.starts_with('-') {
            if !entry_text.borrow().is_empty() {
                entries.push(Entry::new(entry_text.clone()));
            }
            entry_text = Rc::new(RefCell::new(vec![line]));
        } else {
            entry_text.borrow_mut().push(line);
        }
    }
    if !entry_text.borrow().is_empty() {
        entries.push(Entry::new(entry_text));
    }
    Some(Top {
        section: Section { header, entries },
        revision,
    })
}

/// `ChangelogEntryFormatter.compose` with gbs's defaults. `None` means "ignore this commit".
fn compose(id: &str, subject: &str, body: &str) -> Option<Vec<String>> {
    let cmd_re = Regex::new(r"(?i)^gbp-rpm-ch:\s*(?P<cmd>[a-z-]+)(\s+(?P<args>\S.*))?").ok()?;
    let mut cmds: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in splitlines(body) {
        if let Some(m) = cmd_re.captures(&line) {
            let cmd = m["cmd"].to_lowercase();
            if ["ignore", "short", "full"].contains(&cmd.as_str()) {
                cmds.push(cmd);
            } else {
                log::warning(&format!(
                    "Ignoring unknown gbp-command '{line}' in commit {id}"
                ));
            }
        } else {
            lines.push(line);
        }
    }
    if cmds.iter().any(|c| c == "ignore") {
        return None;
    }
    let bts_re = Regex::new(&format!(r"(?i)^(?P<tag>{META_BTS}):\s*(?P<ids>.*)")).ok()?;
    let id_re = Regex::new(r"[A-Za-z0-9#_\-]+").ok()?;
    let mut tags: Vec<(String, Vec<String>)> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    for line in lines {
        if let Some(m) = bts_re.captures(&line) {
            let ids: Vec<String> = id_re
                .find_iter(&m["ids"])
                .map(|i| i.as_str().trim().to_string())
                .collect();
            let tag = m["tag"].to_string();
            match tags.iter_mut().find(|(t, _)| *t == tag) {
                Some((_, v)) => v.extend(ids),
                None => tags.push((tag, ids)),
            }
        } else {
            body.push(line);
        }
    }
    let mut text = vec![format!("- {subject}")];
    if cmds.iter().any(|c| c == "full") && !cmds.iter().any(|c| c == "short") {
        text.extend(
            body.iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| format!("  {l}")),
        );
    }
    for (tag, ids) in tags {
        let msg = format!(" ({}: {})", tag, ids.join(", "));
        let last = text.last().map_or(0, |l| l.chars().count());
        if last + msg.chars().count() >= MAX_LINE {
            text.push(" ".into());
        }
        if let Some(l) = text.last_mut() {
            l.push_str(&msg);
        }
    }
    Some(text)
}

fn commit_info(repo: &Path, sha: &str) -> Option<(String, String)> {
    let out = git(
        repo,
        &[
            "show",
            "--pretty=format:%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd%x00%s%x00%f%x00%b%x00",
            "-z",
            "--date=raw",
            "--no-renames",
            "--name-status",
            sha,
        ],
    )?;
    let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    let f = |i: usize| {
        fields
            .get(i)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    };
    Some((f(6)?, f(8)?))
}

fn identity(repo: &Path) -> Option<(String, String)> {
    let pick = |env: &str, key: &str| -> Option<String> {
        std::env::var(env)
            .ok()
            .or_else(|| {
                git_text(repo, &["config", key]).map(|v| v.trim_end_matches('\n').to_string())
            })
            .filter(|v| !v.is_empty())
    };
    Some((
        pick("GIT_AUTHOR_NAME", "user.name")?,
        pick("GIT_AUTHOR_EMAIL", "user.email")?,
    ))
}

fn today() -> Option<String> {
    let out = Command::new("date")
        .arg("+%a %b %d %Y")
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// Updates the changelog like `git-rpm-ch` would.
///
/// # Errors
/// Fails if the file cannot be written or the editor fails.
pub fn run(o: &Options) -> Result<Outcome> {
    let repo = o.repo.as_path();
    if gbp_conf_has_settings(repo, &["rpm-ch"]) {
        unsupported!("gbp.conf present");
    }
    // check_repo_state: HEAD must be a branch
    if git(repo, &["symbolic-ref", "HEAD"]).is_none() {
        unsupported!("not on a branch");
    }
    let spec_path = repo.join(&o.spec_file);
    if !spec_path.is_file() {
        unsupported!("spec file not found");
    }
    let spec_abs = crate::util::abspath(&spec_path);
    let spec_dir = spec_abs.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = spec_abs
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let changes_path = spec_dir.join(format!("{stem}.changes"));
    let ch_path = match o.changelog_file.as_str() {
        "SPEC" | "auto" => unsupported!("changelog in spec file"),
        "CHANGES" => changes_path,
        other => repo.join(other),
    };
    if ch_path.extension().is_some_and(|e| e == "spec") {
        unsupported!("spec file as changelog");
    }
    // Existing sections
    let mut sections: Vec<String> = Vec::new();
    let mut top: Option<Top> = None;
    if ch_path.exists() {
        let Ok(bytes) = std::fs::read(&ch_path) else {
            unsupported!("changelog unreadable");
        };
        let Ok(text) = String::from_utf8(bytes) else {
            unsupported!("changelog is not UTF-8");
        };
        let Some(mut raw) = raw_sections(&text) else {
            unsupported!("invalid first line");
        };
        if !raw.is_empty() {
            let first = raw.remove(0);
            let Some(t) = parse_top(&first) else {
                unsupported!("cannot parse the topmost section");
            };
            top = Some(t);
        }
        sections = raw;
    } else {
        log::info(&format!(
            "Changelog '{}' not found, creating new changelog file",
            ch_path.display()
        ));
    }
    let Some((name, email)) = identity(repo) else {
        unsupported!("no git identity");
    };
    // New entries
    let mut entries: Vec<Entry> = Vec::new();
    if let Some(msg) = &o.message {
        for line in splitlines(msg) {
            if !line.trim().is_empty() {
                entries.push(Entry::new(Rc::new(RefCell::new(vec![format!(
                    "- {}",
                    line.trim()
                )]))));
            }
        }
    } else {
        let since = if o.all {
            None
        } else if let Some(s) = &o.since {
            Some(s.clone())
        } else {
            let Some(rev) = top.as_ref().and_then(|t| t.revision.clone()) else {
                unsupported!("no revision in the changelog header");
            };
            if rev.chars().any(char::is_whitespace) {
                unsupported!("unusable revision");
            }
            let Some(sha) = git_text(
                repo,
                &["rev-parse", "--quiet", "--verify", &format!("{rev}^0")],
            ) else {
                unsupported!("changelog revision {rev} is not in the repository");
            };
            let sha = sha.lines().next().unwrap_or("").to_string();
            log::info(&format!("Continuing from commit '{sha}'"));
            Some(sha)
        };
        let range = since.as_ref().map(|s| format!("{s}..HEAD"));
        let mut args = vec!["log", "--pretty=format:%H"];
        if let Some(r) = &range {
            args.push(r);
        }
        args.extend(["--no-merges", "--"]);
        let Some(log_out) = git_text(repo, &args) else {
            unsupported!("git log failed");
        };
        let mut commits: Vec<&str> = log_out.lines().map(str::trim).collect();
        commits.reverse();
        if commits.is_empty() {
            log::info(&format!(
                "No changes detected from {} to HEAD.",
                since.as_deref().unwrap_or("None")
            ));
        }
        for sha in commits {
            let Some((subject, body)) = commit_info(repo, sha) else {
                unsupported!("cannot read commit {sha}");
            };
            if let Some(text) = compose(sha, &subject, &body) {
                entries.push(Entry::new(Rc::new(RefCell::new(text))));
            }
        }
    }
    let Some(tag) = git_text(repo, &["describe", "--long", "--always", "HEAD"]) else {
        unsupported!("git describe failed");
    };
    let Some(now) = today() else {
        unsupported!("cannot determine the date");
    };
    let new = Section {
        header: format!("* {now} {name} <{email}> {}\n", tag.trim()),
        entries,
    };
    let mut out = new.render();
    if let Some(t) = &top {
        out.push_str(&t.section.render());
    }
    for s in &sections {
        out.push_str(s);
    }
    if let Err(e) = std::fs::write(&ch_path, out) {
        return gbs(format!("Unable to write changelog file: {e}"));
    }
    if o.message.is_none() && !o.editor_cmd.is_empty() {
        let status = Command::new("sh")
            .arg("-c")
            .arg(format!("{} \"$1\"", o.editor_cmd))
            .arg("sh")
            .arg(&ch_path)
            .current_dir(repo)
            .status();
        if !status.is_ok_and(|s| s.success()) {
            return gbs("Execution failed: editor returned an error".to_string());
        }
    }
    Ok(Outcome::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekday_known_dates() {
        assert_eq!(WEEKDAYS[weekday(2026, 12, 18)], "Fri");
        assert_eq!(WEEKDAYS[weekday(2000, 1, 1)], "Sat");
        assert_eq!(WEEKDAYS[weekday(2024, 2, 29)], "Thu");
    }

    #[test]
    fn time_roundtrip_fixes_weekday() {
        assert_eq!(
            normalize_time("Mon Dec 18 2026").as_deref(),
            Some("Fri Dec 18 2026")
        );
        assert_eq!(normalize_time("Fri Feb 30 2026"), None);
        assert_eq!(
            normalize_time("Fri Dec 5 2026").as_deref(),
            Some("Sat Dec 05 2026")
        );
    }

    #[test]
    fn compose_wraps_bts_and_filters() {
        let t = compose("abc", "subject", "Fixes: #12 #13\nbody line\n").unwrap();
        assert_eq!(t, vec!["- subject (Fixes: #12, #13)"]);
        let long = "x".repeat(70);
        let t = compose("abc", &long, "Closes: 1").unwrap();
        assert_eq!(t.len(), 2);
        assert!(compose("abc", "s", "gbp-rpm-ch: ignore").is_none());
        let t = compose("abc", "s", "gbp-rpm-ch: full\nmore\n\nlast").unwrap();
        assert_eq!(t, vec!["- s", "  more", "  last"]);
    }

    #[test]
    fn author_lines_duplicate_the_previous_entry_like_gbp() {
        let top = parse_top("* Mon Dec 18 2026 A <a@b> v1\n- one\n[Bob]\n- two\n").unwrap();
        assert_eq!(
            top.section.render(),
            "* Fri Dec 18 2026 A <a@b> v1\n- one\n- one\n- two\n\n"
        );
    }
}
