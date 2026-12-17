//! Repository metadata refresh and the build report: the text summary, the
//! HTML page (from depanneur's HTML::Template file) and `report.json`.
use super::buildcmd::BuildOptions;
use super::results::{srpm_repo_path, Shared};
use crate::log;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where depanneur keeps the package-group and pattern files.
fn meta_file(o: &BuildOptions, name: &str) -> PathBuf {
    o.build_root.join("meta").join(name)
}

fn touch(p: &Path) {
    // `touch`: update the time, create the file when it does not exist
    let now = std::time::SystemTime::now();
    if let Ok(f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(p)
    {
        let _ = f.set_modified(now);
    } else if let Ok(f) = std::fs::File::open(p) {
        let _ = f.set_modified(now);
    }
}

/// `createrepo`: runs the external tool over the local repository.
///
/// # Errors
/// Reports a failing `createrepo`.
pub fn createrepo(o: &BuildOptions) -> Result<(), String> {
    let repo = o
        .build_root
        .join(format!("local/repos/{}/{}", o.dist, o.arch));
    if !o.skip_srcrpm {
        touch(&srpm_repo_path(o));
    }
    touch(&o.rpm_repo_path());
    let mut cmd = Command::new("createrepo");
    cmd.args(["--changelog-limit=0", "-q"]);
    if repo.join("repodata").exists() {
        cmd.arg("--update");
    }
    let group = meta_file(o, "group.xml");
    if group.exists() {
        cmd.arg(format!("--groupfile={}", group.display()));
    }
    let st = cmd
        .arg(&repo)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("createrepo failed: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("createrepo failed: {}", st.code().unwrap_or(-1)))
    }
}

/// `update_repo`: refresh the repository after the build and apply the
/// pattern file of a `package-groups` rpm.
///
/// # Errors
/// Reports a failing `createrepo`.
pub fn update_repo(o: &BuildOptions, packages_built: bool) -> Result<(), String> {
    if packages_built {
        log::info("updating local repo");
        createrepo(o)?;
    }
    let mut pattern = meta_file(o, "patterns.xml");
    let mut groups: Vec<PathBuf> = std::fs::read_dir(o.rpm_repo_path())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.strip_prefix("package-groups-").is_some_and(|r| {
                    r.starts_with(|c: char| c.is_ascii_digit()) && n.ends_with(".rpm")
                })
            })
        })
        .collect();
    groups.sort();
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    if let Some(g) = groups.first() {
        let script = format!(
            "cd '{}'; rpm2cpio '{}' | cpio -di",
            tmp.path().display(),
            g.display()
        );
        let _ = Command::new("sh").args(["-c", &script]).status();
        pattern = find_patterns(tmp.path()).unwrap_or_default();
    }
    if !pattern.as_os_str().is_empty() && pattern.exists() {
        let repodata = o
            .build_root
            .join(format!("local/repos/{}/{}/repodata", o.dist, o.arch));
        for e in std::fs::read_dir(&repodata).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().ends_with("patterns.xml.gz") {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let _ = Command::new("modifyrepo")
            .arg(&pattern)
            .arg(&repodata)
            .stdout(Stdio::null())
            .status();
    }
    Ok(())
}

/// `glob("$tmp/*/*/*/patterns.xml")`, first match.
fn find_patterns(root: &Path) -> Option<PathBuf> {
    let dirs = |p: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        v
    };
    for a in dirs(root) {
        for b in dirs(&a) {
            for c in dirs(&b) {
                let f = c.join("patterns.xml");
                if f.exists() {
                    return Some(f);
                }
            }
        }
    }
    None
}

/// A package whose source export failed.
#[derive(Debug, Clone)]
pub struct ExportError {
    pub package_name: String,
    pub package_path: String,
    pub error_info: Vec<String>,
}

/// Everything the report needs besides the shared build results.
#[derive(Debug, Clone, Default)]
pub struct ReportInput {
    pub start_time: String,
    pub gbs_version: String,
    /// Package to the directory of its source tree.
    pub to_build: BTreeMap<String, String>,
    pub skipped: usize,
    pub export_errors: Vec<ExportError>,
    pub expansion_errors: BTreeMap<String, Vec<String>>,
}

enum Node {
    Text(String),
    Var(String),
    If(String, Vec<Node>, Vec<Node>),
    Loop(String, Vec<Node>),
}

fn tag_name(attrs: &str) -> String {
    let a = attrs.trim();
    let a = a
        .strip_prefix("NAME=")
        .or_else(|| a.strip_prefix("name="))
        .or_else(|| a.strip_prefix("Name="))
        .unwrap_or(a);
    a.trim_matches(|c| c == '"' || c == '\'').to_string()
}

/// An open `IF`/`UNLESS`/`LOOP` while parsing.
struct Frame {
    kind: String,
    name: String,
    then: Vec<Node>,
    els: Vec<Node>,
    in_else: bool,
}

fn put(node: Node, stack: &mut [Frame], top: &mut Vec<Node>) {
    match stack.last_mut() {
        Some(f) if f.in_else => f.els.push(node),
        Some(f) => f.then.push(node),
        None => top.push(node),
    }
}

/// Parses the HTML::Template subset depanneur's report uses.
fn parse_template(text: &str) -> Vec<Node> {
    let re =
        regex::Regex::new(r"(?i)<(/?)TMPL_(VAR|IF|UNLESS|ELSE|LOOP)\b([^>]*)>").expect("regex");
    let mut stack: Vec<Frame> = Vec::new();
    let mut top: Vec<Node> = Vec::new();
    let mut last = 0;
    for c in re.captures_iter(text) {
        let m = c.get(0).expect("match");
        if m.start() > last {
            put(
                Node::Text(text[last..m.start()].to_string()),
                &mut stack,
                &mut top,
            );
        }
        last = m.end();
        let close = !c[1].is_empty();
        let kind = c[2].to_ascii_uppercase();
        match (close, kind.as_str()) {
            (false, "VAR") => put(Node::Var(tag_name(&c[3])), &mut stack, &mut top),
            (false, "IF" | "UNLESS" | "LOOP") => stack.push(Frame {
                kind,
                name: tag_name(&c[3]),
                then: Vec::new(),
                els: Vec::new(),
                in_else: false,
            }),
            (false, "ELSE") => {
                if let Some(f) = stack.last_mut() {
                    f.in_else = true;
                }
            }
            (true, _) => {
                if let Some(f) = stack.pop() {
                    let node = match f.kind.as_str() {
                        "LOOP" => Node::Loop(f.name, f.then),
                        "UNLESS" => Node::If(f.name, f.els, f.then),
                        _ => Node::If(f.name, f.then, f.els),
                    };
                    put(node, &mut stack, &mut top);
                }
            }
            _ => {}
        }
    }
    if last < text.len() {
        top.push(Node::Text(text[last..].to_string()));
    }
    top
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty() && s != "0",
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(_)) => true,
    }
}

fn render(nodes: &[Node], ctx: &Map<String, Value>, out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Var(name) => match ctx.get(name) {
                Some(Value::String(s)) => out.push_str(s),
                Some(Value::Number(n)) => out.push_str(&n.to_string()),
                _ => {}
            },
            Node::If(name, a, b) => {
                render(if truthy(ctx.get(name)) { a } else { b }, ctx, out);
            }
            Node::Loop(name, body) => {
                if let Some(Value::Array(rows)) = ctx.get(name) {
                    for r in rows {
                        if let Value::Object(m) = r {
                            render(body, m, out);
                        }
                    }
                }
            }
        }
    }
}

/// Renders the report template with `params`.
#[must_use]
pub fn render_template(template: &str, params: &Map<String, Value>) -> String {
    let nodes = parse_template(template);
    let mut out = String::new();
    render(&nodes, params, &mut out);
    out
}

/// `build_report`: prints the summary, writes `index.html` and
/// `report.json`, and returns depanneur's exit status for the build.
pub fn build_report(
    o: &BuildOptions,
    input: &ReportInput,
    shared: &Shared,
    template_file: &Path,
) -> i32 {
    let localrepo = format!("{}/local/repos", o.build_root.display());
    let base = format!("{localrepo}/{}/{}", o.dist, o.arch);
    let total = (input.to_build.len() + input.export_errors.len()).saturating_sub(input.skipped);
    let succeeded = shared.succeeded.len();
    let mut msg = String::from("*** Build Status Summary ***\n");
    let path_of = |p: &str| input.to_build.get(p).cloned().unwrap_or_default();
    let rel = |log: &str| log.replacen(&format!("{base}/"), "", 1);

    let mut export_details = Vec::new();
    if !input.export_errors.is_empty() {
        msg.push_str(&format!(
            "=== the following packages failed to build because export source files to build environment failed ({}) ===\n",
            input.export_errors.len()
        ));
        for p in &input.export_errors {
            msg.push_str(&format!("{}\n", p.package_name));
            export_details.push(json!({
                "package_name": p.package_name,
                "package_path": p.package_path,
                "error_info": p.error_info.join("<br>"),
            }));
        }
        msg.push('\n');
    }
    let mut expansion_details = Vec::new();
    if !input.expansion_errors.is_empty() {
        let mut pkgs = String::new();
        for (pkg, errs) in &input.expansion_errors {
            pkgs.push_str(&format!("{pkg}:\n  {}\n", errs.join("\n  ")));
            expansion_details.push(json!({
                "package_name": pkg,
                "package_path": path_of(pkg),
                "error_info": errs.join("<br>"),
            }));
        }
        msg.push_str(&format!(
            "=== the following packages failed to build due to missing build dependencies ({}) ===\n{pkgs}\n",
            input.expansion_errors.len()
        ));
    }
    let mut build_details = Vec::new();
    if !shared.errors.is_empty() {
        let mut pkgs = String::new();
        for (pkg, log) in &shared.errors {
            pkgs.push_str(&format!("{pkg}: {log}\n"));
            build_details.push(json!({
                "package_name": pkg,
                "package_path": path_of(pkg),
                "succeeded": 0,
                "log_path": rel(log),
            }));
        }
        msg.push_str(&format!(
            "=== the following packages failed to build due to rpmbuild issue ({}) ===\n{pkgs}",
            shared.errors.len()
        ));
    }
    for (pkg, log) in &shared.succeeded {
        build_details.push(json!({
            "package_name": pkg,
            "package_path": path_of(pkg),
            "succeeded": 1,
            "log_path": rel(log),
        }));
    }
    msg.push_str(&format!(
        "=== Total succeeded built packages: ({succeeded}) ==="
    ));

    let mut report = Map::new();
    report.insert("build_profile".into(), json!(o.dist));
    report.insert("build_arch".into(), json!(o.arch));
    report.insert("build_start_time".into(), json!(input.start_time));
    report.insert("gbs_version".into(), json!(input.gbs_version));
    report.insert(
        "summary".into(),
        json!({
            "packages_total": total,
            // depanneur's JSON shows these two as strings: the first is
            // interpolated into the summary text, the second is
            // scalar() of an empty lexical array, which Perl yields as "0"
            "packages_succeeded": succeeded.to_string(),
            "packages_export_error": if input.export_errors.is_empty() {
                json!("0")
            } else {
                json!(input.export_errors.len())
            },
            "packages_expansion_error": input.expansion_errors.len(),
            "packages_build_error": shared.errors.len(),
        }),
    );
    report.insert("export_details".into(), Value::Array(export_details));
    report.insert("expansion_details".into(), Value::Array(expansion_details));
    report.insert("build_details".into(), Value::Array(build_details));
    report.insert("html_report".into(), json!(format!("{base}/index.html")));
    report.insert(
        "rpm_repo".into(),
        json!(o.rpm_repo_path().display().to_string()),
    );
    if !o.skip_srcrpm {
        report.insert(
            "srpm_repo".into(),
            json!(srpm_repo_path(o).display().to_string()),
        );
    }
    report.insert("build_logs".into(), json!(format!("{base}/logs")));

    // HTML
    if let Ok(tmpl) = std::fs::read_to_string(template_file) {
        let mut params = Map::new();
        for k in [
            "build_profile",
            "build_arch",
            "build_start_time",
            "gbs_version",
        ] {
            params.insert(k.into(), report[k].clone());
        }
        if let Value::Object(sum) = &report["summary"] {
            params.extend(sum.clone());
        }
        if !input.export_errors.is_empty() {
            params.insert("have_export_errors".into(), json!(1));
            params.insert("export_details".into(), report["export_details"].clone());
        }
        if !input.expansion_errors.is_empty() {
            params.insert("have_expansion_errors".into(), json!(1));
            params.insert(
                "expansion_details".into(),
                report["expansion_details"].clone(),
            );
        }
        params.insert("build_details".into(), report["build_details"].clone());
        let _ = std::fs::write(
            format!("{base}/index.html"),
            render_template(&tmpl, &params),
        );
    } else {
        log::warning(&format!(
            "html template {} does not exist.",
            template_file.display()
        ));
    }
    // JSON
    let _ = std::fs::write(
        format!("{base}/report.json"),
        serde_json::to_string(&Value::Object(report)).unwrap_or_default(),
    );

    log::info(&msg);
    log::info(&format!(
        "generated html format report:\n     {base}/index.html"
    ));
    log::info(&format!(
        "generated RPM packages can be found from local repo:\n     {}",
        o.rpm_repo_path().display()
    ));
    if !o.skip_srcrpm {
        log::info(&format!(
            "generated source RPM packages can be found from local repo:\n     {}",
            srpm_repo_path(o).display()
        ));
    }
    log::info(&format!("build logs can be found in:\n     {base}/logs"));
    log::info(&format!(
        "build roots located in:\n     {}.*",
        o.scratch_dir().display()
    ));
    let failed = !shared.errors.is_empty()
        || !input.expansion_errors.is_empty()
        || !input.export_errors.is_empty()
        || (succeeded == 0 && input.skipped == 0);
    i32::from(failed)
}
