//! Static scanner for dangerous commands in RPM spec scriptlets.
use regex::Regex;
use serde_json::json;
use std::path::Path;
use std::sync::OnceLock;

const CRITICAL: &str = "critical";
const WARNING: &str = "warning";
const INFO: &str = "info";

const ROOT_SECTIONS: &[&str] = &[
    "pre",
    "post",
    "preun",
    "postun",
    "pretrans",
    "posttrans",
    "triggerin",
    "triggerun",
    "triggerpostun",
    "preup",
    "postup",
    "verifyscript",
];
const BUILD_SECTIONS: &[&str] = &["prep", "build", "install", "check", "clean"];
const STOP_SECTIONS: &[&str] = &[
    "package",
    "description",
    "changelog",
    "files",
    "patchlist",
    "sourcelist",
    "buildrequires",
    "requires",
];

const RULES: &[(&str, &str, &str, &str)] = &[
    ("SC001", CRITICAL, r"\bmknod\b", "creating device nodes in scriptlets is forbidden (CAP_MKNOD / sandbox escape risk)"),
    ("SC002", CRITICAL, r"\b(mount|umount|losetup|swapon|swapoff)\b", "mount operations in scriptlets can expose/modify the host filesystem (CAP_SYS_ADMIN escape risk)"),
    ("SC003", CRITICAL, r"\b(mkfs(\.[a-z0-9]+)?|mkswap)\b", "filesystem formatting command in scriptlet"),
    ("SC004", CRITICAL, r"/dev/(sd[a-z]+|mmcblk[0-9]+|nvme[0-9]+|hd[a-z]+|xvd[a-z]+|vd[a-z]+|loop[0-9]*|mapper/)", "direct block device access; may read/destroy host disks"),
    ("SC005", CRITICAL, r#"\bdd\b[^;|]*\bof=("|')?/dev/"#, "dd writing to a device node can destroy host data"),
    ("SC006", CRITICAL, r#"(>{1,2}\s*["']?/(proc/sys|sys/)|\btee\s+["']?/(proc/sys|sys/)|/proc/sysrq-trigger|\bsysctl\s+(-w\b|-p\b|[^|;]*=))"#, "writing kernel parameters via /proc, /sys or sysctl"),
    ("SC007", CRITICAL, r"\b(insmod|modprobe|rmmod)\b", "loading/unloading kernel modules from a scriptlet"),
    ("SC008", CRITICAL, r#"\brm\s+-[a-zA-Z]*[rf][a-zA-Z]*\s+(-[a-zA-Z]+\s+)*["']?/\*?["']?\s*(;|&&|\|\||$)"#, "rm -rf targeting / destroys the build root or worse"),
    ("SC009", WARNING, r"\brm\s+-[a-zA-Z]*[rf][a-zA-Z]*\s+(-[a-zA-Z]+\s+)*\$\{?[A-Za-z_][A-Za-z0-9_]*\}?(/|\s|$)", "rm -rf on an unquoted/unverified variable; if the variable is empty this may delete /. Use \"${VAR:?}\" guard and quotes"),
    ("SC010", CRITICAL, r":\s*\(\s*\)\s*\{", "possible fork bomb"),
    ("SC011", CRITICAL, r"\bkill\s+(-[a-zA-Z0-9]+\s+)*1\b|\bkillall5\b", "killing PID 1 / all processes affects the whole environment"),
    ("SC012", CRITICAL, r"ld\.so\.preload", "writing ld.so.preload hijacks every process on the system"),
    ("SC013", WARNING, r"\b(curl|wget)\b[^;|]*\|\s*(sudo\s+)?(env\s+)?(ba|z|da)?sh\b", "downloading and executing remote code in a scriptlet"),
    ("SC020", WARNING, r"\b(curl|wget|nc|ncat|netcat|ssh|scp|sftp|telnet|ftp)\b", "network access in scriptlet; build environment should be offline"),
    ("SC021", WARNING, r"\bchmod\b[^;#]*\b7[67]7\b", "world-writable permission (chmod 777/767)"),
    ("SC022", WARNING, r"\b(useradd|userdel|usermod|groupadd|groupdel|passwd|chpasswd)\b", "account management in scriptlet; affects system accounts"),
    ("SC023", WARNING, r"\b(chroot|nsenter|unshare|setns)\b", "namespace/chroot operation in scriptlet"),
    ("SC024", WARNING, r"/etc/cron|\bcrontab\b", "installing cron jobs from a scriptlet"),
    ("SC025", WARNING, r"\b(iptables|ip6tables|nft|ebtables)\b", "firewall modification in scriptlet"),
];

/// One suspicious line found in a spec file.
#[derive(Debug, PartialEq)]
pub struct Finding {
    /// Spec file path as given to the scanner.
    pub path: String,
    /// Rule identifier, e.g. `SC001`.
    pub rule_id: &'static str,
    /// `critical`, `warning` or `info`.
    pub severity: &'static str,
    /// Spec section without the leading `%`.
    pub section: String,
    /// 1-based line number.
    pub line_no: usize,
    /// The offending line, trimmed.
    pub line: String,
    /// Explanation of the rule.
    pub message: &'static str,
}

fn regexes() -> &'static [Regex] {
    static R: OnceLock<Vec<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        RULES
            .iter()
            .map(|r| Regex::new(r.2).expect("static rule"))
            .collect()
    })
}

fn downgrade(sev: &'static str) -> &'static str {
    if sev == CRITICAL {
        WARNING
    } else {
        INFO
    }
}

fn directive(line: &str) -> Option<String> {
    let rest = line.strip_prefix('%')?;
    if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(
        rest.chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .to_lowercase(),
    )
}

/// Scans spec text and returns all findings in line order.
///
/// ```
/// let f = gbs_rs::speccheck::scan_text("%post\nmknod /x c 1 3\n", "a.spec");
/// assert_eq!((f[0].rule_id, f[0].severity, f[0].line_no), ("SC001", "critical", 2));
/// ```
pub fn scan_text(text: &str, path: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut section: Option<String> = None;
    for (idx, raw) in text.lines().enumerate() {
        let stripped = raw.trim();
        if let Some(word) = directive(stripped) {
            let w = word.as_str();
            if ROOT_SECTIONS.contains(&w) || BUILD_SECTIONS.contains(&w) || w == "files" {
                section = Some(word);
            } else if STOP_SECTIONS.contains(&w) {
                section = None;
            }
        }
        if stripped.is_empty() {
            continue;
        }
        let finding = |rule_id, severity, section: &str, message| Finding {
            path: path.to_string(),
            rule_id,
            severity,
            section: section.to_string(),
            line_no: idx + 1,
            line: stripped.to_string(),
            message,
        };
        if let Some(rest) = stripped.strip_prefix('#') {
            let rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix("needsrootforbuild") {
                if !after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    out.push(finding(
                        "SC031",
                        INFO,
                        section.as_deref().unwrap_or("header"),
                        "needsrootforbuild: whole build runs as root, review necessity",
                    ));
                }
            }
            continue;
        }
        let Some(sec) = section.as_deref().filter(|s| *s != "files") else {
            continue;
        };
        for ((id, sev, _, msg), re) in RULES.iter().zip(regexes()) {
            if re.is_match(raw) {
                let severity = if BUILD_SECTIONS.contains(&sec) {
                    downgrade(sev)
                } else {
                    sev
                };
                out.push(finding(id, severity, sec, msg));
            }
        }
    }
    out
}

/// Scans one spec file (invalid UTF-8 is replaced).
///
/// # Errors
/// Fails if the file cannot be read.
pub fn scan_file(path: &Path) -> crate::error::Result<Vec<Finding>> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    Ok(scan_text(&text, &path.to_string_lossy()))
}

fn summary(f: &[Finding]) -> (usize, usize, usize) {
    let n = |s| f.iter().filter(|x| x.severity == s).count();
    (n(CRITICAL), n(WARNING), n(INFO))
}

/// Number of (critical, warning) findings.
pub fn risks(f: &[Finding]) -> (usize, usize) {
    let (c, w, _) = summary(f);
    (c, w)
}

/// Human readable form of one finding.
pub fn format_finding(f: &Finding) -> String {
    format!(
        "{}:{}: [{}] {} (section %{}): {}\n    -> {}",
        f.path, f.line_no, f.severity, f.rule_id, f.section, f.line, f.message
    )
}

/// Human readable report, ending with a summary line.
pub fn format_text(findings: &[Finding]) -> String {
    let mut lines: Vec<String> = findings.iter().map(format_finding).collect();
    let (c, w, i) = summary(findings);
    lines.push(format!("summary: {c} critical, {w} warning, {i} info"));
    lines.join("\n")
}

/// JSON report with the same shape as the legacy tool.
pub fn format_json(findings: &[Finding]) -> String {
    let (c, w, i) = summary(findings);
    let items: Vec<_> = findings
        .iter()
        .map(|f| json!({"path": f.path, "rule_id": f.rule_id, "severity": f.severity, "section": f.section, "line_no": f.line_no, "line": f.line, "message": f.message}))
        .collect();
    let doc = json!({"findings": items, "summary": {"critical": c, "warning": w, "info": i}});
    serde_json::to_string_pretty(&doc).expect("serializable")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids(t: &str) -> Vec<(&'static str, &'static str)> {
        scan_text(t, "t")
            .iter()
            .map(|f| (f.rule_id, f.severity))
            .collect()
    }
    #[test]
    fn build_sections_are_downgraded() {
        assert_eq!(
            ids("%build\nmknod a\ncurl x\n"),
            [("SC001", "warning"), ("SC020", "info")]
        );
    }
    #[test]
    fn files_comments_and_header_are_ignored() {
        assert!(ids("mknod\n%files\nmknod\n%post\n# mknod\n%description\nmknod\n").is_empty());
    }
    #[test]
    fn needsroot() {
        assert_eq!(ids("# needsrootforbuild\n"), [("SC031", "info")]);
        assert!(ids("# needsrootforbuildX\n").is_empty());
    }
    #[test]
    fn reports() {
        let f = scan_text("%post\nmknod a\n", "t");
        assert!(format_text(&f).ends_with("summary: 1 critical, 0 warning, 0 info"));
        assert!(format_json(&f).contains("\"rule_id\": \"SC001\""));
        assert_eq!(risks(&f), (1, 0));
    }
    #[test]
    fn every_rule_compiles() {
        assert_eq!(regexes().len(), RULES.len());
    }
    proptest::proptest! {
        #[test]
        fn never_panics_and_lines_are_in_range(t in "\\PC{0,400}") {
            for f in scan_text(&t, "p") {
                proptest::prop_assert!(f.line_no >= 1 && f.line_no <= t.lines().count());
            }
        }
    }
}
