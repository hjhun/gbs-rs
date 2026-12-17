//! `gbs qbbuild`: trigger a build on a QuickBuild server.
use crate::cli::QbbuildArgs;
use crate::conf::Config;
use crate::error::{gbs, Error, Result};
use crate::http::curl;
use crate::log;
use std::collections::BTreeMap;
use std::path::Path;

const KEYS: &[&str] = &[
    "build_type",
    "repo_type",
    "build_reference",
    "snapshot_num",
    "build_pkg_list_add",
    "build_pkg_list_modify",
    "build_pkg_list_rm",
];
const MULTI: &[&str] = &[
    "build_pkg_list_add",
    "build_pkg_list_modify",
    "build_pkg_list_rm",
];

fn setting(conf: &Config, env: &str, key: &str) -> Option<String> {
    let nonempty = |v: String| Some(v).filter(|v| !v.is_empty());
    std::env::var(env)
        .ok()
        .and_then(nonempty)
        .or_else(|| conf.opt("quickbuild", key).and_then(nonempty))
}

fn process_value(key: &str, value: &str) -> Result<String> {
    if let Some(path) = value.strip_prefix('@') {
        let path = path.trim();
        log::info(&format!("Reading {key} from file: {path}"));
        let text = std::fs::read_to_string(path).map_err(|_| {
            Error::Gbs(format!(
                "File not found: {path} (resolved to: {})",
                crate::util::abspath(path).display()
            ))
        })?;
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        return Ok(lines.join("\n"));
    }
    if MULTI.contains(&key) && value.contains([' ', '\t']) {
        return Ok(value.split_whitespace().collect::<Vec<_>>().join("\n"));
    }
    Ok(value.to_string())
}

fn escape(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Fills the configuration id and the user-provided variables into the template.
/// Variables that were not provided keep the template's value.
fn render(template: &str, config_id: &str, vars: &BTreeMap<String, String>) -> Result<String> {
    let doc = roxmltree::Document::parse(template)
        .map_err(|e| Error::Gbs(format!("Failed to trigger build: {e}")))?;
    let root = doc.root_element();
    let mut edits = Vec::new();
    let mut set = |node: roxmltree::Node, value: &str| {
        let tag = node.tag_name().name();
        edits.push((node.range(), format!("<{tag}>{}</{tag}>", escape(value))));
    };
    if let Some(n) = root.children().find(|n| n.has_tag_name("configurationId")) {
        set(n, config_id);
    }
    if let Some(v) = root.children().find(|n| n.has_tag_name("variables")) {
        for e in v.children().filter(|n| n.has_tag_name("entry")) {
            let strings: Vec<_> = e.children().filter(|n| n.has_tag_name("string")).collect();
            if let [k, val, ..] = strings[..] {
                if let Some(new) = k.text().and_then(|k| vars.get(&k.to_lowercase())) {
                    set(val, new);
                }
            }
        }
    }
    let mut out = template.to_string();
    for (range, text) in edits.into_iter().rev() {
        out.replace_range(range, &text);
    }
    Ok(out)
}

fn template_path(configured: Option<&str>) -> Result<String> {
    let installed = crate::util::data_file("trigger-qb-config-template.xml");
    let installed = installed.to_string_lossy();
    for p in configured.into_iter().chain([installed.as_ref()]) {
        if Path::new(p).exists() {
            return Ok(p.to_string());
        }
    }
    gbs("Template file not found. Please install gbs-rs or specify --template")
}

/// Sends one request and returns (HTTP status, body).
fn request(args: &[&str], userpwd: &str) -> Result<(String, String)> {
    let mut all = vec!["--silent", "--show-error", "--write-out", "\n%{http_code}"];
    all.extend_from_slice(args);
    let out = curl(&all, Some(userpwd))?;
    if !out.status.success() {
        return gbs(format!(
            "Failed to trigger build: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    Ok((code.to_string(), body.trim().to_string()))
}

/// `gbs qbbuild` entry point.
///
/// # Errors
/// Fails if settings are missing or the server rejects the request.
pub fn main(conf: &Config, args: QbbuildArgs) -> Result<()> {
    let url = args
        .url
        .clone()
        .or_else(|| setting(conf, "QB_URL", "url"))
        .unwrap_or_else(|| "https://quickbuild.tizen.org".into());
    let Some(conf_path) = args
        .conf_path
        .clone()
        .or_else(|| setting(conf, "QB_CONF_PATH", "conf_path"))
    else {
        return gbs("QuickBuild configuration path is required. Please specify --conf-path or add conf_path to [quickbuild] section in .gbs.conf");
    };
    let (Some(user), Some(password)) = (
        setting(conf, "QB_USER", "user"),
        setting(conf, "QB_PASSWORD", "passwd"),
    ) else {
        return gbs("QuickBuild credentials not found. Please set QB_USER and QB_PASSWORD environment variables, or add [quickbuild] section with user/passwd in .gbs.conf");
    };
    let path = template_path(
        args.template
            .clone()
            .or_else(|| setting(conf, "QB_TEMPLATE", "template"))
            .as_deref(),
    )?;
    log::info(&format!("Using template: {path}"));
    log::info(&format!("QuickBuild URL: {url}"));
    log::info(&format!("Configuration path: {conf_path}"));
    let mut vars = BTreeMap::new();
    for k in KEYS {
        if let Some(v) = setting(conf, &format!("QB_VAR_{}", k.to_uppercase()), k) {
            vars.insert(k.to_string(), v);
        }
    }
    for kv in &args.variable {
        let Some((k, v)) = kv.split_once('=') else {
            return gbs(format!(
                "Invalid variable format: {kv}. Use KEY=VALUE format."
            ));
        };
        vars.insert(k.to_lowercase(), v.to_string());
    }
    for (k, v) in vars.iter_mut() {
        *v = process_value(k, v)?;
        log::info(&format!("  {k} = {v}"));
    }
    let creds = format!("{user}:{password}");
    let ids = format!("{url}/rest/ids?configuration_path={conf_path}");
    let (code, id) = request(
        &["--insecure", "--fail", "--max-time", "30", "--url", &ids],
        &creds,
    )?;
    if !code.starts_with('2') {
        return gbs(format!("Failed to get configuration ID: HTTP {code}"));
    }
    log::info(&format!("Configuration ID: {id}"));
    let body = tempfile::NamedTempFile::new()?;
    std::fs::write(
        body.path(),
        render(&std::fs::read_to_string(&path)?, &id, &vars)?,
    )?;
    let data = format!("@{}", body.path().display());
    let target = format!("{url}/rest/build_requests");
    let (code, text) = request(
        &[
            "--max-time",
            "60",
            "-H",
            "Content-Type:",
            "--data-binary",
            &data,
            "--url",
            &target,
        ],
        &creds,
    )?;
    if code != "200" && code != "201" {
        return gbs(format!("Failed to trigger build: HTTP {code} - {text}"));
    }
    log::info("Build triggered successfully!");
    log::info(&format!("Build info: {text}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: &str = "<r><configurationId>x</configurationId><variables><entry><string>BUILD_TYPE</string><string>old</string></entry><entry><string>REPO_TYPE</string><string>keep</string></entry></variables></r>";
    #[test]
    fn only_provided_variables_change() {
        let vars = BTreeMap::from([("build_type".to_string(), "Full & more".to_string())]);
        let out = render(T, "42", &vars).unwrap();
        assert!(out.contains("<configurationId>42</configurationId>"));
        assert!(
            out.contains("<string>Full &amp; more</string>")
                && out.contains("<string>keep</string>")
        );
    }
    #[test]
    fn malformed_template() {
        assert!(render("<r", "1", &BTreeMap::new()).is_err());
    }
    #[test]
    fn values() {
        assert_eq!(process_value("build_pkg_list_add", "a  b").unwrap(), "a\nb");
        assert_eq!(
            process_value("build_reference", "Ref. Snapshot").unwrap(),
            "Ref. Snapshot"
        );
        assert!(process_value("x", "@/no/such/file").is_err());
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "# c\none\n\ntwo\n").unwrap();
        assert_eq!(
            process_value("x", &format!("@{}", f.path().display())).unwrap(),
            "one\ntwo"
        );
    }
    #[test]
    fn missing_settings() {
        let conf = Config::from_files(vec![]).unwrap();
        let args = QbbuildArgs {
            url: None,
            conf_path: None,
            template: None,
            variable: vec![],
        };
        assert!(main(&conf, args).is_err());
    }
}
