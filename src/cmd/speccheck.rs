//! `gbs speccheck`
use crate::cli::SpeccheckArgs;
use crate::error::{gbs, Result};
use crate::speccheck as sc;
use crate::util::abspath;
use std::path::{Path, PathBuf};

fn specs_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "spec"))
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    v.sort();
    v
}

/// Locates spec files from a repo dir, packaging dir or spec file path.
pub fn find_specs(path: &Path, name: Option<&str>) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    let mut specs = specs_in(&path.join("packaging"));
    if specs.is_empty() {
        specs = specs_in(path);
    }
    if let Some(n) = name {
        specs.retain(|p| p.file_name().is_some_and(|f| f == n));
    }
    specs
}

/// Runs the scanner and prints the report.
///
/// # Errors
/// Fails if no spec is found, or with `--strict` if there are critical findings.
pub fn main(args: &SpeccheckArgs) -> Result<()> {
    let path = abspath(&args.path);
    let specs = find_specs(&path, args.spec.as_deref());
    if specs.is_empty() {
        return gbs(format!("no spec file found under {}", path.display()));
    }
    let mut findings = Vec::new();
    for s in &specs {
        findings.extend(sc::scan_file(s)?);
    }
    if args.format == "json" {
        println!("{}", sc::format_json(&findings));
    } else if findings.is_empty() {
        crate::log::info(&format!(
            "no dangerous command found in {} spec file(s)",
            specs.len()
        ));
    } else {
        println!("{}", sc::format_text(&findings));
    }
    let (critical, _) = sc::risks(&findings);
    if critical > 0 {
        if args.strict {
            return gbs(format!("spec check failed: {critical} critical finding(s) (run without --strict to only warn)"));
        }
        crate::log::warning(&format!(
            "{critical} critical finding(s) in spec scriptlets, please review"
        ));
    }
    Ok(())
}
