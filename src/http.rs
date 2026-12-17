//! Downloads through the `curl` CLI. Credentials are passed on stdin, never in argv.
use crate::error::{Error, Result};
use crate::log;
use crate::safe_url::SafeUrl;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Escapes a value for a double-quoted string in a curl config file.
pub fn curl_quote(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Runs curl with `args`, feeding `user:password` through `--config -` when given.
///
/// # Errors
/// Fails if curl cannot be started.
pub fn curl(args: &[&str], userpwd: Option<&str>) -> Result<Output> {
    let mut cmd = Command::new("curl");
    cmd.args(["--config", "-"]).args(args);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Url(format!("failed to run curl: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(up) = userpwd {
            // curl may exit before reading its config; its status and stderr
            // then carry the real error, so a broken pipe is not fatal here.
            let _ = writeln!(stdin, "user = \"{}\"", curl_quote(up));
        }
    }
    Ok(child.wait_with_output()?)
}

enum Attempt {
    Done(bool),
    Retry(String),
}

fn once(url: &SafeUrl, dest: &Path, no_cache: bool) -> Result<Attempt> {
    let out_path = dest.to_string_lossy();
    let mut args = vec![
        "--silent",
        "--show-error",
        "--fail",
        "--location",
        "--insecure",
        "--connect-timeout",
        "30",
        "--speed-limit",
        "1024",
        "--speed-time",
        "60",
        "--max-time",
        "240",
        "--write-out",
        "%{http_code}",
        "--output",
        &out_path,
    ];
    if no_cache {
        args.extend(["-H", "Pragma: no-cache", "-H", "Cache-Control: no-cache"]);
    }
    args.extend(["--url", url.as_str()]);
    let creds = url.user.as_ref().map(|u| match &url.passwd {
        Some(p) => format!("{u}:{p}"),
        None => format!("{u}:"),
    });
    let out = curl(&args, creds.as_deref())?;
    if out.status.success() {
        return Ok(Attempt::Done(true));
    }
    let http = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Ok(match (out.status.code(), http.trim()) {
        (_, "404") | (Some(37), _) => Attempt::Done(false),
        (_, "401" | "403") => Attempt::Retry(format!("authenticate failed on: {url}")),
        (Some(28), _) | (_, "503") => Attempt::Retry(format!(
            "connect timeout to {url}, maybe it's caused by proxy settings, please check."
        )),
        (Some(130) | None, _) => return Err(Error::Gbs("interrupted".into())),
        _ => Attempt::Retry(format!("URL error on {url}: {err}")),
    })
}

/// Downloads `url` to `dest`. Returns `false` if the server says it does not exist.
///
/// Transient failures are retried up to three times. TLS certificates are not
/// verified, matching the legacy tool.
///
/// # Errors
/// Fails after the last retry, or if curl cannot run.
pub fn grab(url: &SafeUrl, dest: &Path, no_cache: bool) -> Result<bool> {
    log::debug(&format!("fetching {url} => {}", dest.display()));
    let mut last = String::new();
    for attempt in 1..=3u32 {
        match once(url, dest, no_cache)? {
            Attempt::Done(found) => return Ok(found),
            Attempt::Retry(msg) => {
                log::warning(&format!("fetch {url} failed (attempt {attempt}/3): {msg}"));
                last = msg;
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_secs(1 << attempt));
                }
            }
        }
    }
    Err(Error::Url(last))
}

/// Fetches a URL into memory with certificate verification on; `None` on 404.
///
/// # Errors
/// Fails on any other transport or HTTP error.
pub fn get_text(url: &str) -> Result<Option<String>> {
    let out = curl(
        &[
            "--silent",
            "--show-error",
            "--location",
            "--write-out",
            "\n%{http_code}",
            "--url",
            url,
        ],
        None,
    )?;
    if !out.status.success() {
        return Err(Error::Url(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    match code {
        "404" => Ok(None),
        c if c.starts_with('2') => Ok(Some(body.to_string())),
        c => Err(Error::Url(format!("HTTP {c} from {url}"))),
    }
}
