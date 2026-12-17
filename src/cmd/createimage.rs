//! `gbs createimage`
use crate::cli::CreateimageArgs;
use crate::error::{gbs, Result};
use crate::util::s;
use crate::{log, proc};

fn argv(args: &CreateimageArgs) -> Vec<String> {
    let mut v = proc::argv(&["sudo", "mic", "create", "auto"]);
    v.push(s(&args.ks_file));
    if let Some(o) = &args.outdir {
        v.push(format!("--outdir={o}"));
    }
    if args.tmpfs {
        v.push("--tmpfs".into());
    }
    v.push("--record-pkgs=name".into());
    v
}

/// `gbs createimage` entry point.
///
/// # Errors
/// Fails if the ks file is missing or mic fails.
pub fn main(args: &CreateimageArgs) -> Result<()> {
    if !args.ks_file.exists() {
        return gbs(format!(
            "specified ks file {} does not exist",
            args.ks_file.display()
        ));
    }
    log::info(&format!(
        "creating image for ks file: {}",
        args.ks_file.display()
    ));
    if proc::run(&argv(args), None)? != 0 {
        return gbs("failed to create image");
    }
    log::info("Done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_metacharacters_stay_in_one_argument() {
        let a = CreateimageArgs {
            ks_file: "a; rm -rf x.ks".into(),
            outdir: Some("$(id)".into()),
            tmpfs: true,
        };
        assert_eq!(
            argv(&a),
            [
                "sudo",
                "mic",
                "create",
                "auto",
                "a; rm -rf x.ks",
                "--outdir=$(id)",
                "--tmpfs",
                "--record-pkgs=name"
            ]
        );
    }
    #[test]
    fn missing_ks_file() {
        let a = CreateimageArgs {
            ks_file: "/nope.ks".into(),
            outdir: None,
            tmpfs: false,
        };
        assert!(main(&a).is_err());
    }
}
