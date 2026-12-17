//! `gbs submit`
use crate::cli::SubmitArgs;
use crate::conf::Config;
use crate::error::{gbs, Result};
use crate::git::Repo;
use crate::log;
use crate::util::{self, abspath, expanduser};

const PROMPT: &str = "
# Please enter the message for your tag. Lines starting with '#'
# will be ignored, and an empty message aborts the submission.
#";

fn message_from_editor(conf: &Config) -> Result<String> {
    let template = [
        ".gbs/templates/submit_message",
        "~/.gbs/templates/submit_message",
        "/etc/gbs/templates/submit_message",
    ]
    .iter()
    .map(|p| abspath(expanduser(p)))
    .find(|p| p.exists());
    let initial = match template {
        Some(p) => std::fs::read_to_string(p)?,
        None => PROMPT.to_string(),
    };
    let raw = util::edit(conf, &initial)?;
    let useful: Vec<&str> = raw.lines().filter(|l| !l.starts_with('#')).collect();
    Ok(useful.join("\n").trim().to_string())
}

fn utc_stamp() -> Result<String> {
    let out = std::process::Command::new("date")
        .args(["-u", "+%Y%m%d.%H%M%S"])
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Chooses the target part of an automatic submit tag.
fn target_for(
    explicit: Option<&str>,
    upstream: Option<&str>,
    remote: &str,
    branch: &str,
) -> String {
    let target = match (
        explicit,
        upstream.and_then(|u| u.strip_prefix(&format!("{remote}/"))),
    ) {
        (Some(t), _) => t.to_string(),
        (None, Some(t)) => t.to_string(),
        (None, None) => {
            log::warning(&format!("Can't find upstream branch for current branch {branch}. Gbs uses the local branch name as the target. Please consider to use git-branch --set-upstream to set upstream remote branch."));
            branch.to_string()
        }
    };
    if target == "master" {
        "trunk".into()
    } else {
        target
    }
}

/// `gbs submit` entry point.
///
/// # Errors
/// Fails if the tag cannot be created or pushed. A tag that fails to push is deleted.
pub fn main(conf: &Config, args: SubmitArgs) -> Result<()> {
    if !conf.orphan_packaging().is_empty() && args.commit == "HEAD" {
        log::error("You seem to be submitting a development branch of an (orphan) packaging branch. Please export your changes to the packaging branch with 'gbs devel export' and submit from there.");
        return gbs("Refusing to submit from devel branch");
    }
    let message = match &args.msg {
        Some(m) => m.clone(),
        None => message_from_editor(conf)?,
    };
    if message.is_empty() {
        return gbs("tag message is required");
    }
    let repo = Repo::open(&args.gitdir)?;
    let commit = repo
        .out(&["rev-parse", "--verify", &args.commit])?
        .trim()
        .to_string();
    let branch = repo.branch()?;
    let upstream = repo
        .try_out(&[
            "rev-parse",
            "--abbrev-ref",
            &format!("{branch}@{{upstream}}"),
        ])
        .map(|u| u.trim().to_string());
    let remote = match (&args.remote, &upstream) {
        (Some(r), _) => r.clone(),
        (None, Some(u)) => u.split('/').next().unwrap_or("origin").to_string(),
        (None, None) => {
            log::info(
                "no upstream set for the current branch, using 'origin' as the remote server",
            );
            "origin".into()
        }
    };
    let tag = match &args.tag {
        Some(t) => {
            let re = regex::Regex::new(r"^submit/\S+/\d{8}\.\d{6}$").expect("static regex");
            if !re.is_match(t) {
                return gbs(format!("invalid tag {t}, valid tag format is submit/$target/$date.$time. For example:\n      submit/trunk/20130128.022439 "));
            }
            t.clone()
        }
        None => format!(
            "submit/{}/{}",
            target_for(
                args.target.as_deref(),
                upstream.as_deref(),
                &remote,
                &branch
            ),
            utc_stamp()?
        ),
    };
    log::info(&format!("creating tag: {tag}"));
    let mut cmd = vec!["tag", "-m", &message];
    match (&args.user_key, args.sign) {
        (Some(k), _) => cmd.extend(["-u", k.as_str()]),
        (None, true) => cmd.push("-s"),
        (None, false) => cmd.push("-a"),
    }
    cmd.extend([tag.as_str(), commit.as_str()]);
    repo.out(&cmd)
        .map_err(|e| crate::error::Error::Gbs(format!("failed to create tag {tag}: {e}")))?;
    log::info(&format!("pushing tag to remote '{remote}'"));
    if let Err(e) = repo.out(&["push", &remote, &format!("refs/tags/{tag}")]) {
        let _ = repo.out(&["tag", "-d", &tag]);
        return gbs(format!("failed to push tag {tag} :{e}"));
    }
    log::info("done.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::target_for;
    #[test]
    fn targets() {
        assert_eq!(
            target_for(None, Some("origin/tizen"), "origin", "x"),
            "tizen"
        );
        assert_eq!(target_for(None, Some("other/tizen"), "origin", "x"), "x");
        assert_eq!(target_for(None, None, "origin", "master"), "trunk");
        assert_eq!(target_for(Some("t"), Some("origin/a"), "origin", "x"), "t");
    }
}
