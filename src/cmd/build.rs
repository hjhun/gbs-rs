//! `gbs build`: resolves configuration and hands off to depanneur.
mod fetch_sources;
mod manifest;

use crate::cli::BuildArgs;
use crate::conf::{is_true, Config, Profile};
use crate::error::{gbs, Error, Result};
use crate::git::Repo;
use crate::repo::{local_archs, RepoParser};
use crate::rpm_store::{self, Store, KEEP_VERSIONS, PRUNE_GRACE};
use crate::safe_url::SafeUrl;
use crate::util::{self, abspath, expanduser, s};
use crate::{log, proc, speccheck, worktree};
use std::path::{Path, PathBuf};

pub const SUPPORTED_ARCHS: &[&str] = &[
    "x86_64",
    "i586",
    "armv6l",
    "armv7hl",
    "armv7l",
    "aarch64",
    "aarch64ilp32",
    "aarch64_ilp32",
    "mips",
    "mipsel",
    "riscv32",
    "riscv64",
];

/// Wrapper command needed to build `arch` on a different host architecture.
pub fn personality(arch: &str) -> Option<&'static str> {
    match arch {
        "ia32" | "i686" | "i586" | "i386" | "sparc" | "sparcv8" => Some("linux32"),
        "ppc" => Some("powerpc32"),
        "s390" => Some("s390"),
        _ => None,
    }
}

/// Turns a profile section name into a valid obs-build config name.
///
/// ```
/// assert_eq!(gbs_rs::cmd::build::conf_name("profile.10.1-standard"), "tizen10.1_standard");
/// ```
pub fn conf_name(profile: &str) -> String {
    let p = profile.replacen("profile.", "", 1);
    let p = if p.starts_with(|c: char| c.is_ascii_digit()) {
        format!("tizen{p}")
    } else {
        p
    };
    p.replace('-', "_")
}

/// gbs scratch directory for the current user.
pub fn gbs_tmpdir(conf: &Config) -> PathBuf {
    Path::new(&conf.tmpdir()).join(format!("{}-gbs", util::username()))
}

/// Validates `-A` or falls back to the host architecture.
pub fn resolve_arch(arg: Option<&str>) -> Result<String> {
    let arch = match arg {
        Some(a) => a.to_string(),
        None => {
            let h = util::hostarch();
            log::info(&format!("No arch specified, using system arch: {h}"));
            h
        }
    };
    if !SUPPORTED_ARCHS.contains(&arch.as_str()) {
        return gbs(format!(
            "arch {arch} not supported, supported archs are: {} ",
            SUPPORTED_ARCHS.join(",")
        ));
    }
    Ok(arch)
}

/// Build root before worktree suffixes: CLI, environment, profile, then config.
pub fn base_buildroot(conf: &Config, arg: Option<&str>, profile: &Profile) -> Result<String> {
    let raw = match arg {
        Some(b) => b.to_string(),
        None => match std::env::var("TIZEN_BUILD_ROOT") {
            Ok(v) => v,
            Err(_) => match &profile.buildroot {
                Some(b) => b.clone(),
                None => conf.get("general", "buildroot")?,
            },
        },
    };
    let re = regex::Regex::new("[^a-zA-Z0-9:._-]").expect("static regex");
    let vars = [
        ("tmpdir", s(gbs_tmpdir(conf))),
        ("profile", re.replace_all(&profile.name, "_").into_owned()),
    ];
    util::substitute(&expanduser(&raw), &vars)
}

/// Produces the `--repository`, `--dist` and `--configdir` options.
pub fn repo_and_conf_opts(
    conf: &Config,
    profile: &Profile,
    arch: &str,
    cli_repos: &[String],
    dist: Option<&str>,
    skip_conf_repos: bool,
) -> Result<Vec<String>> {
    let tmp = gbs_tmpdir(conf);
    let cache = util::temp_dir(&tmp, "gbscache")?;
    log::info("generate repositories ...");
    let mut repos: Vec<SafeUrl> = if skip_conf_repos {
        vec![]
    } else {
        profile.repos.iter().map(|r| r.url.clone()).collect()
    };
    for r in cli_repos {
        let spec = if r.contains("://") {
            r.clone()
        } else if Path::new(r).exists() {
            s(abspath(r))
        } else {
            log::warning(&format!("local repo: {r} does not exist"));
            continue;
        };
        match SafeUrl::new(&spec, None, None) {
            Ok(u) => repos.push(u),
            Err(e) => log::warning(&format!("Invalid repo {r}: {e}")),
        }
    }
    if repos.is_empty() {
        return gbs("No package repository specified.");
    }
    if !local_archs(&repos)?.contains(arch) {
        log::warning(&format!("No local package repository for arch {arch}"));
    }
    let parser = RepoParser::new(&repos, cache.path())?;
    let urls = parser.repos_for(arch);
    if urls.is_empty() {
        let shown: Vec<String> = repos.iter().map(|r| r.to_string()).collect();
        return gbs(format!(
            "no available repositories found for arch {arch} under the following repos:\n{}",
            shown.join("\n")
        ));
    }
    let mut opts: Vec<String> = urls
        .iter()
        .map(|u| format!("--repository={}", u.full()))
        .collect();
    let distconf = tmp.join(format!("{}.conf", conf_name(&profile.name)));
    let source = match (dist, &profile.buildconf, &parser.buildconf) {
        (Some(d), _, _) => PathBuf::from(d),
        (None, Some(b), _) => PathBuf::from(b),
        (None, None, Some(found)) => {
            log::info(&format!("build conf has been downloaded at:\n      {}", distconf.display()));
            found.clone()
        }
        (None, None, None) => return gbs("failed to get build conf from repos, please use snapshot repo or specify build config using -D option"),
    };
    std::fs::copy(&source, &distconf).map_err(|e| {
        Error::Gbs(format!(
            "Failed to copy build conf: {e}: '{}'",
            source.display()
        ))
    })?;
    let distconf = abspath(distconf);
    let stem = distconf.file_stem().map(s).unwrap_or_default();
    if stem.contains('-') {
        return gbs("build config file must end with .conf, and can't contain '-'");
    }
    opts.push(format!("--dist={stem}"));
    opts.push(format!(
        "--configdir={}",
        s(distconf.parent().unwrap_or(Path::new("/")))
    ));
    Ok(opts)
}

fn binary_names(conf: &Config, args: &BuildArgs, dirs: &[String]) -> Result<Vec<String>> {
    let pkgdir = conf.packaging_dir(&args.packaging_dir)?;
    let commit = match &args.commit {
        Some(c) => c.as_str(),
        None if args.include_all => "WC.UNTRACKED",
        None => "HEAD",
    };
    let mut names = Vec::new();
    for dir in dirs {
        let dir = Path::new(dir);
        let (main, mut specs) = util::guess_spec(dir, &pkgdir, None, commit)?;
        specs.push(main);
        for spec in specs {
            let name = if args.include_all {
                crate::spec::parse_file(&dir.join(&spec))?.name
            } else {
                let text = util::show_file_from_rev(dir, &spec, commit).ok_or_else(|| {
                    Error::Gbs(format!("failed to checkout {spec} from commit: {commit}"))
                })?;
                crate::spec::parse(&text).name
            };
            if name.is_empty() {
                return gbs(format!("can't parse Name from {spec}"));
            }
            names.push(name);
        }
    }
    Ok(names)
}

fn split_list(v: &str) -> Vec<String> {
    v.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect()
}

/// Options that map one-to-one from gbs flags to depanneur flags.
fn simple_opts(a: &BuildArgs, exclude: Option<&str>, debug: bool) -> Vec<String> {
    let mut o = Vec::new();
    let flag = |o: &mut Vec<String>, on: bool, f: &str| {
        if on {
            o.push(f.to_string());
        }
    };
    let val = |o: &mut Vec<String>, v: Option<&str>, f: &str| {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            o.push(format!("{f}={v}"));
        }
    };
    o.extend(
        exclude
            .into_iter()
            .filter(|e| !e.is_empty())
            .flat_map(|e| e.split(','))
            .map(|e| format!("--exclude={e}")),
    );
    val(
        &mut o,
        a.exclude_from_file.as_deref(),
        "--exclude-from-file",
    );
    flag(&mut o, a.overwrite, "--overwrite");
    flag(&mut o, a.clean_once, "--clean-once");
    flag(&mut o, a.clean_repos, "--clean-repos");
    flag(&mut o, a.debug || debug, "--debug");
    flag(&mut o, a.incremental, "--incremental");
    flag(&mut o, a.no_configure, "--no-configure");
    flag(&mut o, a.keep_packs, "--keep-packs");
    flag(&mut o, a.use_higher_deps, "--use-higher-deps");
    flag(&mut o, a.not_export_source, "--not-export-source");
    flag(&mut o, a.baselibs, "--baselibs");
    flag(&mut o, a.skip_srcrpm, "--skip-srcrpm");
    flag(&mut o, a.fail_fast, "--fail-fast");
    val(&mut o, a.keepgoing.as_deref(), "--keepgoing");
    flag(&mut o, a.disable_debuginfo, "--disable-debuginfo");
    val(&mut o, Some(a.style.as_str()), "--style");
    flag(&mut o, a.export_only, "--export-only");
    flag(&mut o, a.with_submodules, "--with-submodules");
    flag(&mut o, a.nocumulate, "--nocumulate");
    o
}

/// All depanneur options derived from package selection and build tuning flags.
fn tuning_opts(
    conf: &Config,
    a: &BuildArgs,
    exclude: Option<&str>,
    debug: bool,
) -> Result<Vec<String>> {
    let mut o = simple_opts(a, exclude, debug);
    let mut binaries = split_list(&a.binary_list);
    if !a.package_list.is_empty() {
        binaries.extend(binary_names(conf, a, &split_list(&a.package_list))?);
    }
    if let Some(f) = &a.package_from_file {
        let text = std::fs::read_to_string(f)
            .map_err(|_| Error::Gbs(format!("specified package list file {f} not exists")))?;
        let dirs: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        binaries.extend(binary_names(conf, a, &dirs)?);
    }
    if !binaries.is_empty() {
        o.push(format!("--binary-list={}", binaries.join(",")));
    }
    if let Some(f) = &a.binary_from_file {
        if !Path::new(f).exists() {
            return gbs(format!("specified binary list file {f} not exists"));
        }
        o.push(format!("--binary-from-file={f}"));
    }
    if a.deps {
        o.push("--deps".into());
    }
    if a.rdeps {
        o.push("--rdeps".into());
    }
    if a.kvm {
        o.extend([
            "--clean".to_string(),
            "--vm-type=kvm".into(),
            format!("--vm-memory={}", a.vm_memory),
            format!("--vm-disk={}", a.vm_disk),
            format!("--vm-swap={}", a.vm_swap),
            format!("--vm-diskfilesystem={}", a.vm_diskfilesystem),
        ]);
        if !Path::new(&a.vm_initrd).exists() {
            return gbs("Check file to exists vm-initrd");
        }
        o.push(format!("--vm-initrd={}", a.vm_initrd));
        if !Path::new(&a.vm_kernel).exists() {
            return gbs("Check file to exists vm-kernel");
        }
        o.push(format!("--vm-kernel={}", a.vm_kernel));
    }
    if a.icecream > 0 {
        o.push(format!("--icecream={}", a.icecream));
    }
    if !a.preordered_list.is_empty() {
        let items: Vec<&str> = a.preordered_list.split(',').map(str::trim).collect();
        o.push(format!("--preordered-list={}", items.join(",")));
    }
    if !a.profiling.is_empty() {
        o.push(format!("--profiling={}", a.profiling));
    }
    if let Some(r) = a.release.as_ref().filter(|r| !r.is_empty()) {
        o.push(format!("--release={r}"));
    }
    o.push(format!("--threads={}", a.threads));
    if a.kvm {
        let loops = std::fs::read_dir("/dev")?.flatten().filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.match_indices("loop")
                .any(|(i, _)| n[i + 4..].starts_with(|c: char| c.is_ascii_digit()))
        });
        if a.threads >= loops.count() as i64 {
            return gbs(
                "When using the kvm, loop device should be larger than the threads option.",
            );
        }
    }
    o.push(format!(
        "--packaging-dir={}",
        conf.packaging_dir(&a.packaging_dir)?
    ));
    if !a.failures_to_rebuild.is_empty() {
        let f: Vec<&str> = a.failures_to_rebuild.split('|').map(str::trim).collect();
        o.push(format!("--failures-to-rebuild={}", f.join("|")));
        o.push(format!("--rebuild-count={}", a.rebuild_count));
    }
    Ok(o)
}

/// Path of the depanneur executable.
pub fn depanneur() -> String {
    match std::env::var("VIRTUAL_ENV") {
        Ok(v) => format!("{v}/usr/bin/depanneur"),
        Err(_) => "depanneur".into(),
    }
}

/// Assembles the complete depanneur argv for one work directory.
fn depanneur_argv(
    conf: &Config,
    a: &BuildArgs,
    env: &BuildEnv,
    exclude: Option<&str>,
    workdir: &Path,
) -> Result<Vec<String>> {
    let BuildEnv {
        debug,
        explicit_conf,
        arch,
        profile,
    } = *env;
    let mut cmd = Vec::new();
    if util::hostarch() != arch {
        cmd.extend(personality(arch).map(str::to_string));
    }
    cmd.extend([depanneur(), format!("--arch={arch}")]);
    if a.clean {
        cmd.push("--clean".into());
    }
    if a.noinit {
        cmd.push("--noinit".into());
    } else {
        cmd.extend(repo_and_conf_opts(
            conf,
            profile,
            arch,
            &a.repositories,
            a.dist.as_deref(),
            a.skip_conf_repos,
        )?);
    }
    cmd.push(format!("--path={}", workdir.display()));
    if a.ccache {
        cmd.push("--ccache".into());
    }
    if let Some(v) = a.pkg_ccache.as_ref().filter(|v| !v.is_empty()) {
        cmd.push(format!("--pkg-ccache={v}"));
    }
    if let Some(v) = a.extra_packs.as_ref().filter(|v| !v.is_empty()) {
        cmd.push(format!("--extra-packs={v}"));
    }
    cmd.extend(tuning_opts(conf, a, exclude, debug)?);
    if a.include_all {
        cmd.push("--include-all".into());
    }
    let opt = |cmd: &mut Vec<String>, v: &Option<String>, f: &str| {
        if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
            cmd.push(format!("{f}={v}"));
        }
    };
    opt(&mut cmd, &a.commit, "--commit");
    opt(&mut cmd, &a.upstream_branch, "--upstream-branch");
    opt(&mut cmd, &a.upstream_tag, "--upstream-tag");
    let from_conf =
        explicit_conf.is_some_and(|c| c != Path::new(".gbs.conf")) || a.full_build || a.deps_build;
    if a.fallback_to_native || (from_conf && is_true(&conf.get("general", "fallback_to_native")?)) {
        cmd.push("--fallback-to-native".into());
    }
    opt(&mut cmd, &a.squash_patches_until, "--squash-patches-until");
    if a.no_patch_export {
        cmd.push("--no-patch-export".into());
    }
    cmd.extend(a.define.iter().map(|d| format!("--define={d}")));
    opt(&mut cmd, &a.spec, "--spec");
    let orphan = conf.orphan_packaging();
    if !orphan.is_empty() {
        cmd.push(format!("--spec-commit={orphan}"));
    }
    Ok(cmd)
}

fn check_specs(conf: &Config, a: &BuildArgs, workdir: &Path) -> Result<()> {
    if a.spec_check == "off" {
        return Ok(());
    }
    let dir = workdir.join(
        conf.packaging_dir(&a.packaging_dir)
            .unwrap_or_else(|_| "packaging".into()),
    );
    let mut specs = crate::cmd::speccheck::find_specs(&dir, a.spec.as_deref());
    specs.retain(|p| p.parent() == Some(dir.as_path()));
    let mut findings = Vec::new();
    for p in specs {
        findings.extend(speccheck::scan_file(&p)?);
    }
    for f in &findings {
        let text = speccheck::format_finding(f);
        if f.severity == "info" {
            log::info(&text)
        } else {
            log::warning(&text)
        }
    }
    let (critical, warning) = speccheck::risks(&findings);
    if critical + warning > 0 {
        log::warning(&format!("spec check: {} potential risk(s) found ({critical} critical, {warning} warning) in spec file(s), please review the findings above; use --spec-check=strict to enforce blocking", critical + warning));
    }
    if a.spec_check == "strict" && critical > 0 {
        return gbs("critical dangerous command(s) found in spec file(s), build aborted (use --spec-check=warn to only warn, --spec-check=off to disable)");
    }
    Ok(())
}

/// Settings shared by every build target of one invocation.
#[derive(Clone, Copy)]
struct BuildEnv<'a> {
    debug: bool,
    explicit_conf: Option<&'a Path>,
    arch: &'a str,
    profile: &'a Profile,
}

/// One directory to build with its own build root.
#[derive(Debug, PartialEq)]
struct Target {
    workdir: PathBuf,
    buildroot: String,
    label: String,
    is_main: bool,
}

fn targets(a: &BuildArgs, workdir: &Path, base: &str) -> Result<Vec<Target>> {
    if a.worktree.is_empty() {
        let linked = worktree::is_worktree(workdir);
        return Ok(vec![Target {
            workdir: workdir.into(),
            buildroot: base.into(),
            label: "main".into(),
            is_main: !linked,
        }]);
    }
    let mut out = Vec::new();
    for raw in a
        .worktree
        .iter()
        .flat_map(|w| w.split(','))
        .map(str::trim)
        .filter(|w| !w.is_empty())
    {
        let path = abspath(expanduser(raw));
        worktree::validate(&path)?;
        let branch = worktree::branch_name(&path).unwrap_or_else(|| {
            log::warning(&format!(
                "could not determine branch for worktree {}, using directory name as identifier",
                path.display()
            ));
            path.file_name().map(s).unwrap_or_default()
        });
        let buildroot = worktree::buildroot(base, &branch)?;
        log::info(&format!(
            "worktree build target: path={}, branch={branch}, build_root={buildroot}",
            path.display()
        ));
        if path == workdir {
            log::info(&format!(
                "worktree {} is the current directory, skipping duplicate",
                path.display()
            ));
            continue;
        }
        out.push(Target {
            workdir: path,
            buildroot,
            label: format!("worktree({branch})"),
            is_main: false,
        });
    }
    Ok(out)
}

fn build_one(conf: &Config, a: &BuildArgs, env: &BuildEnv, t: &Target) -> Result<i32> {
    let profile = env.profile;
    let mut exclude: Vec<String> = a
        .exclude
        .clone()
        .filter(|e| !e.is_empty())
        .into_iter()
        .collect();
    if !profile.exclude_packages.is_empty() {
        log::info(&format!(
            "the following packages have been excluded build from gbs config:\n   {}",
            profile.exclude_packages.join("\n   ")
        ));
        exclude.extend(profile.exclude_packages.iter().cloned());
    }
    let exclude = exclude.join(",");
    std::env::set_var("TIZEN_BUILD_ROOT", abspath(&t.buildroot));
    check_specs(conf, a, &t.workdir)?;
    let argv = depanneur_argv(conf, a, env, Some(&exclude), &t.workdir)?;
    // Not logged verbatim: --repository values can carry credentials.
    log::debug(&format!("running {}", argv[0]));
    let store = rpm_store(conf);
    let root = abspath(&t.buildroot);
    let scope = rpm_store::Scope::new(&profile.name, &repository_args(&argv));
    if let Some(st) = &store {
        rpm_store::best_effort("before build", st.prepare(&root, &scope));
    }
    let code = match native_build(&argv, &root) {
        Some(code) => Ok(code),
        None => proc::run(&argv, None),
    };
    if let Some(st) = &store {
        rpm_store::best_effort(
            "after build",
            st.finish(&root, &scope, KEEP_VERSIONS, PRUNE_GRACE),
        );
    }
    code
}

/// Builds the worktree targets in child processes, `jobs` at a time.
///
/// Each child runs this command again for one target (it sets cwd, build root
/// and local configuration, which are per process) and writes its output to
/// `<build root>/gbs-rs-build.log`. Without `--keepgoing` no new target
/// starts after one failed.
fn build_targets_in_parallel(targets: &[Target], jobs: usize, keepgoing: bool) -> Result<()> {
    use std::io::IsTerminal;
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    // ask for the sudo password once, not in several children at the same time
    if std::io::stdin().is_terminal() {
        let _ = proc::run(&proc::argv(&["sudo", "-v"]), None);
    }
    log::info(&format!(
        "building {} targets, {} at a time",
        targets.len(),
        jobs.min(targets.len())
    ));
    let guard = signal_hook::flag::register(
        signal_hook::consts::SIGINT,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let results = worktree::run_pool(targets.len(), jobs, keepgoing, |i| {
        let t = &targets[i];
        let log_path = abspath(&t.buildroot).join("gbs-rs-build.log");
        let started = std::time::Instant::now();
        log::info(&format!(
            "[{}] {}: started, log: {}",
            i + 1,
            t.label,
            log_path.display()
        ));
        let status = (|| -> std::io::Result<i32> {
            if let Some(dir) = log_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let out = std::fs::File::create(&log_path)?;
            let err = out.try_clone()?;
            let st = std::process::Command::new(&exe)
                .args(&args)
                .env(worktree::CHILD_TARGET_ENV, i.to_string())
                .stdin(std::process::Stdio::null())
                .stdout(out)
                .stderr(err)
                .status()?;
            Ok(st.code().unwrap_or(128))
        })()
        .unwrap_or_else(|e| {
            log::error(&format!("{}: {e}", t.label));
            1
        });
        let took = crate::depanneur::timing::fmt_duration(started.elapsed());
        if status == 0 {
            log::info(&format!(
                "[{}] Build succeeded for {} ({took})",
                i + 1,
                t.label
            ));
        } else {
            log::error(&format!(
                "[{}] Build failed for {} ({took}), see {}",
                i + 1,
                t.label,
                log_path.display()
            ));
        }
        status
    });
    if let Ok(id) = guard {
        signal_hook::low_level::unregister(id);
    }
    for (t, r) in targets.iter().zip(&results) {
        if r.is_none() {
            log::info(&format!("not started: {}", t.label));
        }
    }
    if results.iter().any(|r| *r != Some(0)) {
        return gbs("some packages failed to be built");
    }
    log::info("All builds done");
    Ok(())
}

/// Runs the build in process unless `GBS_DEPANNEUR=external` forces the Perl
/// tool or an argument is one the port does not handle; `None` means run Perl.
fn native_build(argv: &[String], root: &Path) -> Option<i32> {
    if std::env::var("GBS_DEPANNEUR").as_deref() == Ok("external") {
        return None;
    }
    // a personality wrapper (linux32 ...) comes before the program name
    let start = argv.iter().position(|w| w.ends_with("depanneur"))?;
    if start != 0 {
        let exe = std::env::current_exe().ok()?;
        return native_build_wrapped(&argv[..start], &argv[start..], root, &exe);
    }
    native_build_here(argv, root)
}

/// Hidden first argument that runs the in-process depanneur in a child.
pub const NATIVE_CHILD: &str = "__native-depanneur";

/// Runs the in-process depanneur under a personality wrapper: the wrapper
/// starts this program again, so the whole build (`uname -m` included) sees
/// the personality, as depanneur does when gbs starts it through the wrapper.
/// The child creates `marker` when the input needs the Perl tool.
///
/// `None` means run the Perl tool (with the wrapper) instead.
#[must_use]
pub fn native_build_wrapped(
    wrapper: &[String],
    argv: &[String],
    root: &Path,
    exe: &Path,
) -> Option<i32> {
    let dir = tempfile::tempdir().ok()?;
    let marker = dir.path().join("use-depanneur");
    let level = if crate::log::is_debug() {
        "debug"
    } else if crate::log::is_verbose() {
        "verbose"
    } else {
        "-"
    };
    let mut cmd: Vec<String> = wrapper.to_vec();
    cmd.extend([
        exe.display().to_string(),
        NATIVE_CHILD.into(),
        marker.display().to_string(),
        root.display().to_string(),
        level.into(),
    ]);
    cmd.extend(argv.iter().cloned());
    let code = match proc::run(&cmd, None) {
        Ok(c) => c,
        Err(e) => {
            log::info(&format!("using depanneur: {e}"));
            return None;
        }
    };
    (!marker.exists()).then_some(code)
}

/// The child side of [`native_build_wrapped`]: `marker root level argv...`.
#[must_use]
pub fn native_child(args: &[String]) -> i32 {
    let [marker, root, level, argv @ ..] = args else {
        log::error("usage: __native-depanneur MARKER ROOT LEVEL DEPANNEUR-ARGV...");
        return 2;
    };
    log::setup(level == "verbose", level == "debug");
    match native_build_here(argv, Path::new(root)) {
        Some(code) => code,
        None => match std::fs::write(marker, "") {
            Ok(()) => 0,
            Err(e) => {
                log::error(&format!("{marker}: {e}"));
                1
            }
        },
    }
}

fn native_build_here(argv: &[String], root: &Path) -> Option<i32> {
    use crate::depanneur::argv::parse;
    use crate::depanneur::build::{run, Outcome};
    use crate::depanneur::repomd::CurlFetcher;
    use crate::depanneur::results::SystemSudo;
    let run_cfg = match parse(&argv[1..], root) {
        Ok(r) => r,
        Err(why) => {
            log::info(&format!("using depanneur: {why}"));
            return None;
        }
    };
    match run(&run_cfg, std::sync::Arc::new(SystemSudo), &CurlFetcher) {
        Ok(Outcome::Status(code)) => Some(code),
        Ok(Outcome::External(why)) => {
            log::info(&format!("using depanneur: {why}"));
            None
        }
        Err(e) => {
            log::error(&e);
            Some(1)
        }
    }
}

/// The `--repository` values of a depanneur command line.
fn repository_args(argv: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--repository=") {
            out.push(v.to_string());
        } else if a == "--repository" {
            out.extend(it.next().cloned());
        }
    }
    out
}

/// The shared RPM store from `[general] rpm_cache`; an empty value turns it off.
fn rpm_store(conf: &Config) -> Option<Store> {
    let dir = conf.get("general", "rpm_cache").ok()?;
    let dir = dir.trim();
    (!dir.is_empty()).then(|| Store::new(abspath(expanduser(dir))))
}

/// `gbs build` entry point.
///
/// # Errors
/// Fails if configuration is invalid or depanneur reports a failure.
pub fn main(
    conf: &mut Config,
    a: BuildArgs,
    debug: bool,
    explicit_conf: Option<&Path>,
) -> Result<()> {
    if a.commit.is_some() && a.include_all {
        return Err(Error::Usage(
            "--commit can't be specified together with --include-all".into(),
        ));
    }
    if a.noinit && (a.clean || a.clean_once) {
        return Err(Error::Usage(
            "--noinit can't be specified together with --clean or --clean-once".into(),
        ));
    }
    let mut workdir = a.gitdir.clone();
    match Repo::open(&workdir) {
        Ok(repo) => workdir = repo.path,
        Err(_) if a.spec.is_some() => {
            return gbs("git project can't be found for --spec, give it in argument or cd into it")
        }
        Err(_) => {}
    }
    if explicit_conf.is_none() && (a.full_build || a.deps_build) {
        let arch = a.arch.clone().unwrap_or_default();
        fetch_sources::create_autoconf(conf, &arch, a.snapshot.as_deref(), a.full_build)?;
        log::info("Create ~/.gbs.conf.auto using reference binary id");
    }
    conf.read_local(&workdir)?;
    let arch = resolve_arch(a.arch.as_deref())?;
    let mut profile = conf.profile(a.profile.as_deref())?;
    let _sources;
    if a.full_build || a.deps_build {
        let dir = fetch_sources::prepare(conf, &a, &mut profile, &workdir)?;
        workdir = dir.path().to_path_buf();
        std::env::set_current_dir(&workdir)?;
        _sources = dir;
    }
    let env = BuildEnv {
        debug,
        explicit_conf,
        arch: &arch,
        profile: &profile,
    };
    let base = base_buildroot(conf, a.buildroot.as_deref(), &profile)?;
    let targets = targets(&a, &workdir, &base)?;
    if targets.is_empty() {
        return gbs("no build targets specified");
    }
    if a.worktree.is_empty() {
        if build_one(conf, &a, &env, &targets[0])? != 0 {
            return gbs("some packages failed to be built");
        }
        return Ok(());
    }
    if let Some(i) = worktree::child_target() {
        // one target of a parallel worktree build (see build_targets_in_parallel)
        let t = targets
            .get(i)
            .ok_or_else(|| Error::Gbs(format!("no worktree build target {i}")))?;
        if !t.is_main {
            conf.read_local(&t.workdir)?;
        }
        if build_one(conf, &a, &env, t)? != 0 {
            return gbs(format!("some packages failed to be built in {}", t.label));
        }
        return Ok(());
    }
    log::info(&format!("build targets ({}):", targets.len()));
    for (i, t) in targets.iter().enumerate() {
        log::info(&format!(
            "  [{}] {}: path={}, build_root={}",
            i + 1,
            t.label,
            t.workdir.display(),
            t.buildroot
        ));
    }
    let keepgoing = !a.keepgoing.as_deref().unwrap_or("").is_empty();
    let jobs = worktree::jobs();
    if jobs > 1 && targets.len() > 1 && !a.full_build && !a.deps_build {
        return build_targets_in_parallel(&targets, jobs, keepgoing);
    }
    let mut ok = true;
    for t in &targets {
        let bar = "=".repeat(60);
        for line in [
            bar.clone(),
            format!("Building: {}", t.label),
            format!("  workdir:    {}", t.workdir.display()),
            format!("  build_root: {}", t.buildroot),
            bar,
        ] {
            log::info(&line);
        }
        if !t.is_main {
            conf.read_local(&t.workdir)?;
        }
        if build_one(conf, &a, &env, t)? != 0 {
            log::error(&format!("Build failed for {}", t.label));
            ok = false;
            if a.keepgoing.as_deref().unwrap_or("").is_empty() {
                return gbs(format!("some packages failed to be built in {}", t.label));
            }
        } else {
            log::info(&format!("Build succeeded for {}", t.label));
        }
    }
    if !ok {
        return gbs("some packages failed to be built");
    }
    log::info("All builds done");
    Ok(())
}

#[cfg(test)]
mod tests;
