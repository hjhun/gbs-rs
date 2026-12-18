//! Port of the command assembly in depanneur's `build_package`: the
//! `/usr/bin/build` argument lists for one package.
//!
//! Words are what the shell would hand to the program; the Perl code joins
//! them into one string, so quoting such as `--stage="-bb"` is resolved here.
use std::path::{Path, PathBuf};

/// Virtual machine settings (`--vm-*`).
#[derive(Debug, Clone, Default)]
pub struct VmOptions {
    pub kind: String,
    pub memory: String,
    pub swap: String,
    pub disk: String,
    pub disk_filesystem: String,
    pub initrd: String,
    pub kernel: String,
}

/// depanneur options and derived paths that shape the `build` command.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub arch: String,
    /// Colon separated architecture policy (`--arch` of `build`).
    pub archpath: String,
    pub dist: String,
    pub dist_configs: String,
    pub build_root: PathBuf,
    pub package_repos: Vec<String>,
    /// `uid:gid` of the invoking user when neither is root.
    pub uid_gid: Option<(u32, u32)>,
    /// Worker count (`--threads`), at least 1.
    pub max_threads: usize,
    pub online_cpus: usize,
    /// `queryconfig target` output; empty falls back to `arch`.
    pub target_arch: String,
    pub noinit: bool,
    pub keep_packs: bool,
    pub use_higher_deps: bool,
    pub ccache: bool,
    pub pkg_ccache: String,
    pub icecream: String,
    pub create_baselibs: bool,
    /// Comma separated, as given on the command line.
    pub extra_packs: String,
    /// Packages whose build config sets `useccache`.
    pub ccache_pkgs: Vec<String>,
    pub clean: bool,
    pub cleanonce: bool,
    pub vm: VmOptions,
    pub release_tag: String,
    pub nocumulate: bool,
    pub failures_to_rebuild: String,
    pub rebuild_count: String,
    pub disable_debuginfo: bool,
    pub defines: Vec<String>,
    pub skip_srcrpm: bool,
    pub incremental: bool,
    pub run_configure: bool,
    pub not_export_source: bool,
    /// `git`, `tar` or `obs`.
    pub style: String,
    /// Directory with the spec files inside a source tree.
    pub packaging_dir: String,
}

/// One package to build.
#[derive(Debug, Clone, Default)]
pub struct Job {
    pub name: String,
    pub version: String,
    pub release: String,
    /// Spec file found while collecting packages.
    pub filename: String,
    /// The spec sets `%skipsrcrpm`.
    pub skipsrcrpm: bool,
    /// The package is listed in the not-export file.
    pub in_not_export_list: bool,
    /// Binary packages the spec produces.
    pub subpacks: Vec<String>,
    /// The incremental build directory already exists in the build root.
    pub builddir_exists: bool,
    /// Source archive named by the spec (`Source0`), if any.
    pub source: Option<String>,
    /// Root of the package's source tree.
    pub project_base_path: String,
    /// Position in the build (`[index/count]` of the start message); 0 hides it.
    pub index: usize,
    pub count: usize,
}

/// The commands for one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInvocation {
    /// An initial `--no-build` run that prepares the build root (incremental).
    pub pre: Option<Vec<String>>,
    /// The build itself.
    pub main: Vec<String>,
    /// Output goes to `/dev/null` (several workers).
    pub quiet: bool,
    /// The build root (`scratch.<arch>.<thread>`).
    pub scratch: PathBuf,
    /// Where `build` leaves its log.
    pub logpath: PathBuf,
    /// The package was built from the source tree and not exported.
    pub not_ex: bool,
    /// The spec file handed to `build`.
    pub srpm_filename: String,
}

impl BuildOptions {
    #[must_use]
    pub fn scratch_dir(&self) -> PathBuf {
        self.build_root
            .join(format!("local/BUILD-ROOTS/scratch.{}", self.arch))
    }

    #[must_use]
    pub fn rpm_repo_path(&self) -> PathBuf {
        self.build_root
            .join(format!("local/repos/{}/{}/RPMS", self.dist, self.arch))
    }
}

/// Online CPUs like `sysconf(_SC_NPROCESSORS_ONLN)`.
#[must_use]
pub fn online_cpus() -> usize {
    let from_sys = std::fs::read_to_string("/sys/devices/system/cpu/online")
        .ok()
        .and_then(|t| {
            t.trim().split(',').try_fold(0usize, |n, r| {
                let (a, b) = r.split_once('-').unwrap_or((r, r));
                Some(n + b.parse::<usize>().ok()? - a.parse::<usize>().ok()? + 1)
            })
        });
    from_sys
        .or_else(|| std::thread::available_parallelism().ok().map(Into::into))
        .unwrap_or(1)
}

fn base_name(p: &str) -> &str {
    Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(p)
}

/// Builds the `build` command lines for `job` on `thread`.
///
/// `cleaned` lists the workers that were cleaned already (`--clean-once`)
/// and is updated like depanneur's `@cleaned`.
#[must_use]
pub fn build_invocation(
    o: &BuildOptions,
    job: &Job,
    thread: usize,
    cleaned: &mut Vec<usize>,
) -> BuildInvocation {
    let spec_name = base_name(&job.filename).to_string();
    let pkg_path = o.build_root.join(format!(
        "local/sources/{}/{}-{}-{}",
        o.dist, job.name, job.version, job.release
    ));
    let in_pkg_path = format!("{}/{spec_name}", pkg_path.display());
    let mut not_ex = false;
    let srpm_filename = if (o.style == "git" || o.style == "tar") && !o.incremental {
        if o.not_export_source {
            not_ex = job.in_not_export_list && o.vm.kind != "kvm";
            if not_ex {
                job.filename.clone()
            } else {
                in_pkg_path
            }
        } else {
            in_pkg_path
        }
    } else {
        job.filename.clone()
    };

    let w = |s: &str| s.to_string();
    let mut a: Vec<String> = vec![w("/usr/bin/build")];
    if let Some((u, g)) = o.uid_gid {
        a.extend([w("--uid"), format!("{u}:{g}")]);
    }
    let nproc = (o.online_cpus / o.max_threads.max(1)).max(1);
    a.push(w("--target"));
    a.push(if o.target_arch.is_empty() {
        o.arch.clone()
    } else {
        o.target_arch.clone()
    });
    a.extend([w("--jobs"), (nproc * 2).to_string()]);
    if o.noinit {
        a.push(w("--no-init"));
    }
    if o.keep_packs {
        a.push(w("--keep-packs"));
    }
    if o.use_higher_deps {
        a.push(w("--use-higher-deps"));
    }
    a.extend([
        w("--cachedir"),
        o.build_root.join("local/cache").display().to_string(),
        w("--dist"),
        format!("{}/{}.conf", o.dist_configs, o.dist),
        w("--arch"),
        o.archpath.clone(),
        srpm_filename.clone(),
    ]);
    if o.ccache {
        a.push(w("--ccache"));
    }
    if !o.pkg_ccache.is_empty() {
        a.extend([w("--pkg-ccache"), o.pkg_ccache.clone()]);
    }
    if !o.icecream.is_empty() {
        a.extend([w("--icecream"), o.icecream.clone()]);
    }
    if o.create_baselibs {
        a.push(w("--baselibs"));
    }
    if !o.extra_packs.is_empty() {
        let packs = o.extra_packs.split(',').collect::<Vec<_>>().join(" ");
        a.push(format!("--extra-packs={packs}"));
    }
    if o.ccache_pkgs.contains(&job.name) {
        a.push(w("--ccache"));
    }
    let repo = o.rpm_repo_path();
    if repo.is_dir() {
        a.extend([w("--repository"), repo.display().to_string()]);
    }
    for r in &o.package_repos {
        a.extend([w("--repository"), r.clone()]);
    }
    if (o.clean || o.cleanonce) && !cleaned.contains(&thread) {
        a.push(w("--clean"));
        if o.cleanonce {
            cleaned.push(thread);
        }
    }
    let scratch = PathBuf::from(format!("{}.{thread}", o.scratch_dir().display()));
    let mut logpath = scratch.join(".build.log");
    if o.vm.kind == "kvm" {
        a.push(w("--kvm"));
        let dir = o.build_root.join(format!(
            "local/repos/{}/{}/logs/{}",
            o.dist, o.arch, job.name
        ));
        logpath = PathBuf::from(format!("{}//.build.log", dir.display()));
        a.extend([w("--logfile"), logpath.display().to_string()]);
    }
    for (flag, v) in [
        ("--vm-memory", &o.vm.memory),
        ("--vm-swap-size", &o.vm.swap),
        ("--vm-disk-size", &o.vm.disk),
        ("--vm-disk-filesystem", &o.vm.disk_filesystem),
        ("--vm-initrd", &o.vm.initrd),
        ("--vm-kernel", &o.vm.kernel),
    ] {
        if !v.is_empty() {
            a.push(format!("{flag}={v}"));
        }
    }
    if !o.release_tag.is_empty() {
        a.push(format!("--release={}", o.release_tag));
    }
    if o.nocumulate {
        a.push(w("--nocumulate"));
    }
    if !o.failures_to_rebuild.is_empty() {
        a.push(format!("--failures-to-rebuild={}", o.failures_to_rebuild));
        a.push(format!("--rebuild-count={}", o.rebuild_count));
    }
    if !o.disable_debuginfo {
        a.push(w("--debug"));
    }
    a.extend([w("--root"), scratch.display().to_string()]);
    for d in &o.defines {
        a.extend([w("--define"), d.clone()]);
    }

    let mut pre = None;
    if o.incremental {
        if !job.builddir_exists || a.iter().any(|x| x == "--clean") {
            let mut inc = a.clone();
            inc.push(w("--no-build"));
            if !inc.iter().any(|x| x == "--clean") {
                inc.push(w("--clean"));
            }
            pre = Some(inc);
        }
        if o.run_configure {
            for m in ["%configure", "%reconfigure", "%autogen"] {
                a.extend([w("--define"), format!("{m} echo")]);
            }
        }
        a.extend([w("--root"), scratch.display().to_string()]);
        a.extend([w("--no-topdir-cleanup"), w("--no-init")]);
        a.retain(|x| x != "--clean");
        a.extend([w("--short-circuit"), w("--stage=-bs")]);
    }
    if not_ex {
        a.extend([
            w("--short-circuit"),
            w("--stage=-bs"),
            w("--no-topdir-cleanup"),
        ]);
    } else if o.skip_srcrpm || job.skipsrcrpm {
        a.push(w("--stage=-bb"));
    }
    BuildInvocation {
        pre,
        main: a,
        quiet: o.max_threads > 1,
        scratch,
        logpath,
        not_ex,
        srpm_filename,
    }
}
