//! Command line definition and dispatch.
mod build_args;

pub use build_args::{BuildArgs, DependsArgs};

use crate::cmd;
use crate::conf::Config;
use crate::error::{gbs, Error, Result};
use crate::util::abspath;
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};

/// The command line tool for Tizen package developers.
#[derive(Parser)]
#[command(name = "gbs-rs", version, infer_long_args = true)]
struct Cli {
    /// specify config file for gbs
    #[arg(short, long)]
    conf: Option<PathBuf>,
    /// debug output
    #[arg(short, long)]
    debug: bool,
    /// verbose output
    #[arg(short, long)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// scan spec file(s) for dangerous commands
    Speccheck(SpeccheckArgs),
    /// import spec file/source rpm/tar ball to git repository
    #[command(visible_alias = "im")]
    Import(ImportArgs),
    /// export files and prepare for build
    #[command(visible_alias = "ex")]
    Export(ExportArgs),
    /// local build package
    #[command(visible_alias = "lb")]
    Build(Box<BuildArgs>),
    /// create image using ks file
    #[command(visible_alias = "cr")]
    Createimage(CreateimageArgs),
    /// remote build package
    #[command(visible_alias = "rb")]
    Remotebuild(RemotebuildArgs),
    /// chroot to build root
    #[command(visible_alias = "chr")]
    Chroot(ChrootArgs),
    /// update the changelog file with the git commit messages
    #[command(visible_alias = "ch")]
    Changelog(ChangelogArgs),
    /// submit tag to gerrit and trigger building in OBS
    #[command(visible_alias = "sr")]
    Submit(SubmitArgs),
    /// Clone a git repository
    #[command(visible_alias = "cl")]
    Clone(CloneArgs),
    /// Update a package git repository
    Pull(PullArgs),
    /// Manage devel branches
    Devel(DevelArgs),
    /// trigger build on QuickBuild system
    #[command(visible_alias = "tqb")]
    Qbbuild(QbbuildArgs),
    /// Output reverse depends of packages
    Depends(DependsArgs),
    /// inspect and maintain the shared RPM store (gbs-rs only)
    #[command(name = "rpm-store")]
    RpmStore(RpmStoreArgs),
}

#[derive(Args)]
pub struct RpmStoreArgs {
    #[command(subcommand)]
    pub action: RpmStoreAction,
}

#[derive(Subcommand)]
pub enum RpmStoreAction {
    /// show the store location, its size and how many old versions it holds
    Status,
    /// move RPMs cached in build roots into the store, leaving links behind
    Migrate {
        /// build roots to migrate; default: ~/GBS-ROOT and ~/GBS-ROOT-*
        roots: Vec<PathBuf>,
        /// only report what would be moved
        #[arg(long)]
        dry_run: bool,
    },
    /// remove versions older than the newest ones
    Prune {
        /// versions kept per package name and architecture
        #[arg(long, default_value_t = crate::rpm_store::KEEP_VERSIONS)]
        keep: usize,
        /// never remove files modified within this many hours
        #[arg(long, default_value_t = 24)]
        grace_hours: u64,
        /// only this profile's view (a profile section name or its directory name)
        #[arg(long)]
        profile: Option<String>,
        /// also remove repositories no profile uses
        #[arg(long)]
        unused_repos: bool,
    },
}

#[derive(Args)]
pub struct SpeccheckArgs {
    /// path to git repository, packaging dir or spec file
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// spec file name inside the packaging dir
    #[arg(long, value_parser = basename)]
    pub spec: Option<String>,
    /// exit with error if critical findings exist
    #[arg(long)]
    pub strict: bool,
    /// output format
    #[arg(long, default_value = "text", value_parser = ["text", "json"])]
    pub format: String,
}

#[derive(Args, Default)]
pub struct ImportArgs {
    /// path to spec, srcrpm or tarball
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub author_name: Option<String>,
    #[arg(long)]
    pub author_email: Option<String>,
    #[arg(long)]
    pub upstream_branch: Option<String>,
    #[arg(long)]
    pub upstream_tag: Option<String>,
    #[arg(long)]
    pub upstream_vcs_tag: Option<String>,
    #[arg(long)]
    pub packaging_dir: Option<String>,
    #[arg(long)]
    pub no_pristine_tar: bool,
    #[arg(long)]
    pub filter: Vec<String>,
    #[arg(long)]
    pub allow_same_version: bool,
    #[arg(long)]
    pub native: bool,
    #[arg(long)]
    pub orphan_packaging: bool,
    #[arg(long)]
    pub no_patch_import: bool,
    /// comma separated list of source packages
    #[arg(long)]
    pub source_package_list: Option<String>,
    /// file with one source package per line
    #[arg(long)]
    pub source_package_from_file: Option<PathBuf>,
    /// merge new upstream branch to master
    #[arg(long)]
    pub merge: bool,
}

#[derive(Args)]
pub struct ExportArgs {
    /// path to git repository
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,
    #[arg(short, long)]
    pub outdir: Option<String>,
    #[arg(long, value_parser = basename)]
    pub spec: Option<String>,
    #[arg(short, long)]
    pub commit: Option<String>,
    #[arg(long)]
    pub include_all: bool,
    #[arg(long)]
    pub fallback_to_native: bool,
    #[arg(long)]
    pub source_rpm: bool,
    #[arg(long)]
    pub no_patch_export: bool,
    #[arg(long)]
    pub upstream_branch: Option<String>,
    #[arg(long)]
    pub upstream_tag: Option<String>,
    #[arg(long)]
    pub squash_patches_until: Option<String>,
    #[arg(long)]
    pub packaging_dir: Option<String>,
    #[arg(long)]
    pub outdir_directly: bool,
    #[arg(long)]
    pub with_submodules: bool,
}

#[derive(Args)]
pub struct CreateimageArgs {
    /// ks file to be used for image creation
    #[arg(short = 'K', long)]
    pub ks_file: PathBuf,
    /// image output directory
    #[arg(short = 'O', long)]
    pub outdir: Option<String>,
    /// use tmpfs to accelerate creating the image
    #[arg(long)]
    pub tmpfs: bool,
}

#[derive(Args)]
pub struct RemotebuildArgs {
    /// path to git repository
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,
    #[arg(short = 'T', long)]
    pub target_obsprj: Option<String>,
    #[arg(short = 'B', long)]
    pub base_obsprj: Option<String>,
    #[arg(short = 'P', long)]
    pub profile: Option<String>,
    #[arg(long, value_parser = basename)]
    pub spec: Option<String>,
    #[arg(short, long)]
    pub commit: Option<String>,
    #[arg(long)]
    pub no_patch_export: bool,
    /// get buildlog from build server
    #[arg(long)]
    pub buildlog: bool,
    /// get build status from build server
    #[arg(long)]
    pub status: bool,
    #[arg(short = 'R', long)]
    pub repository: Option<String>,
    #[arg(short = 'A', long)]
    pub arch: Option<String>,
    #[arg(long)]
    pub include_all: bool,
    #[arg(long)]
    pub fallback_to_native: bool,
    #[arg(long)]
    pub upstream_branch: Option<String>,
    #[arg(long)]
    pub upstream_tag: Option<String>,
    #[arg(long)]
    pub squash_patches_until: Option<String>,
    #[arg(long)]
    pub packaging_dir: Option<String>,
}

#[derive(Args)]
pub struct ChrootArgs {
    /// path to build root
    pub buildroot: PathBuf,
    /// chroot as root instead of abuild
    #[arg(short, long)]
    pub root: bool,
}

#[derive(Args)]
pub struct ChangelogArgs {
    /// path to git repository
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,
    #[arg(long, value_parser = basename)]
    pub spec: Option<String>,
    #[arg(short, long)]
    pub since: Option<String>,
    #[arg(short, long)]
    pub all: bool,
    #[arg(short, long)]
    pub message: Option<String>,
    #[arg(long)]
    pub packaging_dir: Option<String>,
}

#[derive(Args)]
pub struct SubmitArgs {
    /// path to git repository
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,
    #[arg(long)]
    pub tag: Option<String>,
    #[arg(short, long)]
    pub msg: Option<String>,
    #[arg(short, long, default_value = "HEAD")]
    pub commit: String,
    #[arg(short, long)]
    pub sign: bool,
    #[arg(short, long)]
    pub user_key: Option<String>,
    #[arg(short, long)]
    pub target: Option<String>,
    #[arg(short, long)]
    pub remote: Option<String>,
}

#[derive(Args)]
pub struct CloneArgs {
    /// path/uri to a git repository
    pub uri: String,
    /// directory to clone into
    pub directory: Option<String>,
    #[arg(long)]
    pub upstream_branch: Option<String>,
    #[arg(long)]
    pub packaging_branch: Option<String>,
    #[arg(long)]
    pub all: bool,
    #[arg(long)]
    pub depth: Option<String>,
}

#[derive(Args)]
pub struct PullArgs {
    #[arg(long)]
    pub upstream_branch: Option<String>,
    #[arg(long)]
    pub depth: Option<String>,
    #[arg(long)]
    pub force: bool,
    #[arg(long)]
    pub all: bool,
}

#[derive(Args)]
pub struct DevelArgs {
    /// [GITDIR] ACTION, where ACTION is start, export, drop, switch or convert
    #[arg(required = true, num_args = 1..=2, value_name = "[GITDIR] ACTION")]
    pub positional: Vec<String>,
    #[arg(skip)]
    pub action: String,
    #[arg(skip)]
    pub gitdir: PathBuf,
    #[arg(long)]
    pub packaging_dir: Option<String>,
    #[arg(long, value_parser = basename)]
    pub spec: Option<String>,
    #[arg(long)]
    pub upstream_tag: Option<String>,
    #[arg(long)]
    pub retain_history: bool,
}

#[derive(Args)]
pub struct QbbuildArgs {
    /// QuickBuild server URL
    #[arg(long)]
    pub url: Option<String>,
    /// QuickBuild configuration path
    #[arg(long)]
    pub conf_path: Option<String>,
    /// path to custom XML template file
    #[arg(long)]
    pub template: Option<String>,
    /// override variable, format: KEY=VALUE
    #[arg(long)]
    pub variable: Vec<String>,
}

fn basename(v: &str) -> std::result::Result<String, String> {
    if Path::new(v).file_name().is_some_and(|f| f == v) {
        Ok(v.to_string())
    } else {
        Err("should be a file name rather than a path".into())
    }
}

/// Splits `devel [GITDIR] ACTION` into its parts (argparse order).
fn resolve_devel(a: &mut DevelArgs) -> Result<()> {
    a.action = a.positional.pop().unwrap_or_default();
    a.gitdir = PathBuf::from(a.positional.pop().unwrap_or_else(|| ".".into()));
    if !["start", "export", "drop", "switch", "convert"].contains(&a.action.as_str()) {
        return Err(Error::Usage(format!(
            "invalid action '{}' (choose from start, export, drop, switch, convert)",
            a.action
        )));
    }
    Ok(())
}

/// Resolves a repository argument and loads its project-local `.gbs.conf`.
fn gitdir(conf: &mut Config, dir: &mut PathBuf) -> Result<()> {
    *dir = abspath(&*dir);
    if !dir.exists() {
        return gbs(format!(
            "specified package dir {} does not exist",
            dir.display()
        ));
    }
    conf.read_local(dir)
}

/// Parses `std::env::args` and runs the selected subcommand.
///
/// # Errors
/// Returns the subcommand's error.
pub fn main() -> Result<()> {
    let cli = Cli::parse();
    crate::log::setup(cli.verbose, cli.debug);
    if let Command::Speccheck(a) = &cli.command {
        return cmd::speccheck::main(a);
    }
    let mut conf = Config::discover()?;
    let debug = cli.debug;
    let explicit = cli.conf.map(abspath);
    let mut command = cli.command;
    // Project-local config first, then --conf on top of it.
    match &mut command {
        Command::Export(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Build(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Remotebuild(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Changelog(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Submit(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Depends(a) => gitdir(&mut conf, &mut a.gitdir)?,
        Command::Devel(a) => {
            resolve_devel(a)?;
            gitdir(&mut conf, &mut a.gitdir)?
        }
        _ => {}
    }
    if let Some(path) = &explicit {
        conf.add(path)?;
    }
    crate::http::apply_ssl_verify(conf.get("general", "ssl_verify").ok().as_deref());
    match command {
        Command::Speccheck(_) => Err(Error::Gbs("unreachable".into())),
        Command::Import(a) => cmd::import::main(&conf, a, debug),
        Command::Export(a) => cmd::export::main(&mut conf, a, debug),
        Command::Build(a) => cmd::build::main(&mut conf, *a, debug, explicit.as_deref()),
        Command::Createimage(a) => cmd::createimage::main(&a),
        Command::Remotebuild(a) => cmd::remotebuild::main(&mut conf, a, debug),
        Command::Chroot(a) => cmd::chroot::main(&a),
        Command::Changelog(a) => cmd::changelog::main(&conf, a),
        Command::Submit(a) => cmd::submit::main(&conf, a),
        Command::Clone(a) => cmd::sync::clone(&conf, a, debug),
        Command::Pull(a) => cmd::sync::pull(&conf, a, debug),
        Command::Devel(a) => cmd::devel::main(&conf, a, debug),
        Command::Qbbuild(a) => cmd::qbbuild::main(&conf, a),
        Command::Depends(a) => cmd::depends::main(&mut conf, a, debug),
        Command::RpmStore(a) => cmd::rpm_store::main(&conf, a),
    }
}

#[cfg(test)]
mod tests;
