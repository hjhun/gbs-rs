//! Options of `build` and `depends`.
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Default)]
pub struct BuildArgs {
    /// git repository path, which can contain multiple packages
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,

    /// build target arch
    #[arg(short = 'A', long, help_heading = "Build configuration")]
    pub arch: Option<String>,
    /// project (build) configuration file
    #[arg(short = 'D', long, help_heading = "Build configuration")]
    pub dist: Option<String>,
    /// profile from .gbs.conf, with or without the "profile." prefix
    #[arg(short = 'P', long, help_heading = "Build configuration")]
    pub profile: Option<String>,
    /// package repository (rpm-md), repeatable
    #[arg(short = 'R', long = "repository", help_heading = "Build configuration")]
    pub repositories: Vec<String>,
    /// only use repositories given with -R
    #[arg(long, help_heading = "Build configuration")]
    pub skip_conf_repos: bool,
    /// rebuild even if binaries exist
    #[arg(long, help_heading = "Build configuration")]
    pub overwrite: bool,
    /// define macro X with value Y, format "X Y"
    #[arg(long, allow_hyphen_values = true, help_heading = "Build configuration")]
    pub define: Vec<String>,
    /// debug output
    #[arg(long, help_heading = "Build configuration")]
    pub debug: bool,
    /// create -32bit/-64bit/-x86 rpms for other architectures
    #[arg(long, help_heading = "Build configuration")]
    pub baselibs: bool,

    /// build root (default ~/GBS-ROOT/)
    #[arg(short = 'B', long, help_heading = "Build environment")]
    pub buildroot: Option<String>,
    /// delete old build root before initialization
    #[arg(short = 'C', long, help_heading = "Build environment")]
    pub clean: bool,
    #[arg(long, help_heading = "Build environment")]
    pub clean_once: bool,
    #[arg(long, help_heading = "Build environment")]
    pub clean_repos: bool,
    #[arg(long, help_heading = "Build environment")]
    pub fail_fast: bool,
    #[arg(long, help_heading = "Build environment")]
    pub keepgoing: Option<String>,
    #[arg(long, help_heading = "Build environment")]
    pub extra_packs: Option<String>,
    #[arg(long, help_heading = "Build environment")]
    pub keep_packs: bool,
    #[arg(long, help_heading = "Build environment")]
    pub use_higher_deps: bool,
    /// build in a kvm machine instead of chroot
    #[arg(long, help_heading = "Build environment")]
    pub kvm: bool,
    #[arg(long, default_value_t = 4096, help_heading = "Build environment")]
    pub vm_memory: i64,
    #[arg(long, default_value_t = 32768, help_heading = "Build environment")]
    pub vm_disk: i64,
    #[arg(long, default_value_t = 8192, help_heading = "Build environment")]
    pub vm_swap: i64,
    #[arg(long, default_value = "ext4", help_heading = "Build environment")]
    pub vm_diskfilesystem: String,
    #[arg(
        long,
        default_value = "/usr/share/gbs/initrd",
        help_heading = "Build environment"
    )]
    pub vm_initrd: String,
    #[arg(
        long,
        default_value = "/usr/share/gbs/vmlinuz",
        help_heading = "Build environment"
    )]
    pub vm_kernel: String,
    #[arg(long, help_heading = "Build environment")]
    pub not_export_source: bool,
    /// download all package sources and build them
    #[arg(long, help_heading = "Build environment")]
    pub full_build: bool,
    /// download packages depending on the local package and build them
    #[arg(long, help_heading = "Build environment")]
    pub deps_build: bool,
    #[arg(long, help_heading = "Build environment")]
    pub snapshot: Option<String>,
    /// failures that trigger a rebuild, separated by |
    #[arg(long, default_value = "", help_heading = "Build environment")]
    pub failures_to_rebuild: String,
    #[arg(long, default_value_t = 1, help_heading = "Build environment")]
    pub rebuild_count: i64,
    /// scan spec files for dangerous commands before building
    #[arg(long, default_value = "warn", value_parser = ["warn", "strict", "off"], help_heading = "Build environment")]
    pub spec_check: String,

    #[arg(long, help_heading = "Speed")]
    pub incremental: bool,
    #[arg(long, help_heading = "Speed")]
    pub no_configure: bool,
    /// offline mode
    #[arg(long, help_heading = "Speed")]
    pub noinit: bool,
    #[arg(long, help_heading = "Speed")]
    pub ccache: bool,
    #[arg(long, help_heading = "Speed")]
    pub pkg_ccache: Option<String>,
    #[arg(long, default_value_t = 0, help_heading = "Speed")]
    pub icecream: i64,
    #[arg(long, default_value_t = 1, help_heading = "Speed")]
    pub threads: i64,
    #[arg(long, help_heading = "Speed")]
    pub skip_srcrpm: bool,

    /// commit to build
    #[arg(short, long, help_heading = "Git tree")]
    pub commit: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub include_all: bool,
    #[arg(long, help_heading = "Git tree")]
    pub packaging_dir: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub spec: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub upstream_branch: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub upstream_tag: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub fallback_to_native: bool,
    #[arg(long, help_heading = "Git tree")]
    pub squash_patches_until: Option<String>,
    #[arg(long, help_heading = "Git tree")]
    pub no_patch_export: bool,

    /// git worktree(s) to build, comma separated or repeated
    #[arg(long, help_heading = "Worktree")]
    pub worktree: Vec<String>,

    #[arg(long, default_value = "", help_heading = "Package selection")]
    pub package_list: String,
    #[arg(long, help_heading = "Package selection")]
    pub package_from_file: Option<String>,
    #[arg(long, default_value = "", help_heading = "Package selection")]
    pub binary_list: String,
    #[arg(long, help_heading = "Package selection")]
    pub binary_from_file: Option<String>,
    #[arg(long, help_heading = "Package selection")]
    pub exclude: Option<String>,
    #[arg(long, help_heading = "Package selection")]
    pub exclude_from_file: Option<String>,
    #[arg(long, help_heading = "Package selection")]
    pub deps: bool,
    #[arg(long, help_heading = "Package selection")]
    pub rdeps: bool,
    #[arg(long, help_heading = "Package selection")]
    pub disable_debuginfo: bool,
    #[arg(long, default_value = "git", help_heading = "Package selection")]
    pub style: String,
    #[arg(long, help_heading = "Package selection")]
    pub export_only: bool,
    #[arg(long, default_value = "", help_heading = "Package selection")]
    pub preordered_list: String,
    #[arg(long, default_value = "", help_heading = "Package selection")]
    pub profiling: String,
    #[arg(long, help_heading = "Package selection")]
    pub with_submodules: bool,
    #[arg(long, help_heading = "Package selection")]
    pub release: Option<String>,
    #[arg(long, help_heading = "Package selection")]
    pub nocumulate: bool,
}

#[derive(Args)]
pub struct DependsArgs {
    /// git repository path, which can contain multiple packages
    #[arg(default_value = ".")]
    pub gitdir: PathBuf,
    #[arg(short = 'A', long)]
    pub arch: Option<String>,
    #[arg(short = 'D', long)]
    pub dist: Option<String>,
    #[arg(short = 'P', long)]
    pub profile: Option<String>,
    #[arg(short = 'R', long = "repository")]
    pub repositories: Vec<String>,
    #[arg(long)]
    pub debug: bool,
    /// output directory for reverse depends files
    #[arg(short, long)]
    pub output: Option<String>,
    /// generate the tar file for xml file
    #[arg(long)]
    pub tarfile: bool,
    #[arg(short = 'B', long)]
    pub buildroot: Option<String>,
    #[arg(short, long)]
    pub commit: Option<String>,
    #[arg(long)]
    pub include_all: bool,
    #[arg(long)]
    pub packaging_dir: Option<String>,
    #[arg(long, default_value = "git")]
    pub style: String,
    #[arg(long)]
    pub local_only: bool,
}
