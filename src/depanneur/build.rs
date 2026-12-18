//! The whole `gbs build` flow of depanneur for git packages: collect and export
//! sources, read the repositories, resolve what has to be built, schedule the
//! builds and write the results. The pieces live in the sibling modules;
//! this one only connects them in depanneur's order.
use super::arch_policy;
use super::buildcmd::{BuildOptions, Job};
use super::buildconf::read_config_dist;
use super::depsolve::Solver;
use super::dirdeps::createdirdeps;
use super::mounts::{builddir, in_container, mount_source_check};
use super::prepare::{parse_packs, prepare, PackInfo, PrepareOptions};
use super::repocache::{refresh_repo, RefreshOptions};
use super::repomd::{createrepomddeps, Fetcher};
use super::report::{build_report, createrepo, update_repo, ReportInput};
use super::results::{scan_local_repo, Shared, Sudo};
use super::rpmspec::{parse, Source, SpecConfig};
use super::runner::{install_interrupt_handlers, worker, Env, SudoKeepalive, SUDO_PERIOD};
use super::schedule::{by_critical_path, execute, Graph, Poll, Scheduler};
use super::timing::{summary, Phases};
use crate::log;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// What `depanneur` would receive on its command line.
#[derive(Debug, Clone, Default)]
pub struct BuildRun {
    pub build: BuildOptions,
    pub prepare: PrepareOptions,
    pub path: String,
    pub configdir: Option<String>,
    pub overwrite: bool,
    pub clean_repos: bool,
    pub dryrun: bool,
    pub fail_fast: bool,
    /// `--keepgoing off`.
    pub keepgoing_off: bool,
    pub binary_list: String,
    pub binary_from_file: String,
    pub deps_build: bool,
    pub rdeps_build: bool,
    pub export_only: bool,
    pub preordered_list: String,
    pub profiling: String,
    pub template_file: PathBuf,
    /// Start ready packages in depanneur's order instead of the critical path first.
    pub depanneur_order: bool,
}

/// Result of `run`.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// depanneur's exit status.
    Status(i32),
    /// The input needs behaviour this port does not have; run the Perl tool.
    External(String),
}

type Messages = BTreeMap<String, Vec<String>>;

fn truthy(v: Option<&str>) -> bool {
    v.is_some_and(|s| !s.is_empty() && s != "0")
}

/// `expand_deps` for every package in `names`; the ones that cannot be expanded.
fn expansion_errors<'a>(
    solver: &mut Solver,
    spec_cfg: &SpecConfig,
    packs: &BTreeMap<String, PackInfo>,
    names: impl Iterator<Item = &'a String>,
    vminstall: &[String],
) -> Messages {
    let mut out = Messages::new();
    for name in names {
        let Some(p) = packs.get(name) else { continue };
        let d = parse(spec_cfg, Source::File(Path::new(&p.filename)), None);
        let mut deps = d.deps.clone();
        let known: HashSet<&String> = d.deps.iter().chain(d.subpacks.iter()).collect();
        let extra: Vec<String> = d
            .prereqs
            .iter()
            .filter(|x| !known.contains(x) && !x.starts_with('%'))
            .cloned()
            .collect();
        deps.extend(extra);
        deps.extend(vminstall.iter().cloned());
        if let Err(e) = solver.get_build(&d.subpacks, &deps) {
            out.insert(name.clone(), e);
        }
    }
    out
}

/// The direct dependency table (`update_pkgddeps`'s input).
fn raw_deps(
    solver: &Solver,
    spec_cfg: &SpecConfig,
    packs: &BTreeMap<String, PackInfo>,
    sub_to_main: &BTreeMap<String, String>,
    skipped: &HashSet<String>,
) -> BTreeMap<String, Vec<String>> {
    let mut raw = BTreeMap::new();
    for (name, p) in packs {
        if skipped.contains(name) {
            continue;
        }
        let d = parse(spec_cfg, Source::File(Path::new(&p.filename)), None);
        let bdeps = solver.direct_deps(&d.deps, &d.prereqs, &d.subpacks);
        let sos = bdeps
            .iter()
            .filter_map(|b| sub_to_main.get(b).cloned())
            .collect();
        raw.insert(name.clone(), sos);
    }
    raw
}

/// `%pkgdeps` and `%pkgrdeps`: transitive dependencies and reverse dependencies.
fn transitive(
    g: &Graph,
    order: &[String],
) -> (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, BTreeSet<String>>,
) {
    let to_set = |m: &BTreeMap<String, Vec<String>>| -> BTreeMap<String, BTreeSet<String>> {
        m.iter()
            .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
            .collect()
    };
    let mut deps = to_set(&g.ddeps);
    let mut rdeps = to_set(&g.rddeps);
    for pkg in order.iter().rev() {
        let Some(ds) = g.ddeps.get(pkg) else { continue };
        let add = rdeps.get(pkg).cloned().unwrap_or_default();
        for d in ds {
            rdeps.entry(d.clone()).or_default().extend(add.clone());
        }
    }
    for pkg in order {
        let Some(rs) = g.rddeps.get(pkg) else {
            continue;
        };
        let add = deps.get(pkg).cloned().unwrap_or_default();
        for r in rs {
            deps.entry(r.clone()).or_default().extend(add.clone());
        }
    }
    (deps, rdeps)
}

/// `get_binary_list`.
fn binary_list(r: &BuildRun) -> Result<Vec<String>, String> {
    let mut bins = Vec::new();
    if !r.binary_from_file.is_empty() {
        let text = std::fs::read_to_string(&r.binary_from_file)
            .map_err(|_| format!("Cant find binary list file {}", r.binary_from_file))?;
        bins.extend(
            text.lines()
                .filter(|l| !l.starts_with('#'))
                .map(str::to_string),
        );
    }
    if !r.binary_list.is_empty() {
        bins.extend(r.binary_list.split(',').map(str::to_string));
    }
    Ok(bins)
}

fn remote_cache(
    repos: &[String],
    cache_dir: &Path,
    fetcher: &dyn Fetcher,
) -> Result<Result<String, Outcome>, String> {
    let mut cache = String::new();
    let mut ok = true;
    for repo in repos {
        let listed =
            if repo.starts_with('/') && !Path::new(repo).join("repodata/repomd.xml").exists() {
                match createdirdeps(repo) {
                    Ok(t) => Ok(t),
                    Err(e) => return Ok(Err(Outcome::External(e))),
                }
            } else {
                createrepomddeps(repo, cache_dir, fetcher)
            };
        match listed {
            Ok(t) => {
                cache.push_str(&t);
                cache.push_str("D:\n");
            }
            Err(e) => {
                eprint!("{e}");
                ok = false;
            }
        }
    }
    if ok {
        Ok(Ok(cache))
    } else {
        Err("repo cache creation failed...".into())
    }
}

fn clear_dir(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !e.file_type().is_ok_and(|t| t.is_symlink()) {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

fn now_string() -> String {
    std::process::Command::new("date")
        .arg("+%Y-%m-%d %H:%M %z")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Runs the build.
///
/// # Errors
/// The messages depanneur reports with `error()`.
#[allow(clippy::too_many_lines)]
pub fn run(r: &BuildRun, sudo: Arc<dyn Sudo>, fetcher: &dyn Fetcher) -> Result<Outcome, String> {
    if r.build.style != "git" {
        return Ok(Outcome::External(format!(
            "style '{}' is not supported",
            r.build.style
        )));
    }
    if !r.preordered_list.is_empty() || !r.profiling.is_empty() {
        return Ok(Outcome::External("preordered list or profiling".into()));
    }
    // depanneur's single-package paths ignore --dryrun and build
    if r.dryrun && (r.build.noinit || r.build.incremental) {
        return Ok(Outcome::External(
            "dry run with --noinit or --incremental".into(),
        ));
    }
    let run_started = std::time::Instant::now();
    let mut phases = Phases::default();
    let mut b = r.build.clone();
    if b.incremental && b.style != "git" {
        return Err("incremental build only support git style packages".into());
    }
    let archs = arch_policy(&b.arch).ok_or_else(|| format!("{} not support", b.arch))?;
    b.archpath = archs.join(":");
    let build_root = b.build_root.clone();
    let scratch_dir = b.scratch_dir();
    if b.noinit {
        let scratch = PathBuf::from(format!("{}.0", scratch_dir.display()));
        if !scratch.exists() {
            return Err(format!(
                "build root:{} does not exist. Please build without --noinit first",
                scratch.display()
            ));
        }
        let text = std::fs::read_to_string(scratch.join(".guessed_dist"))
            .map_err(|e| format!("read dist name failed: {e}"))?;
        let line = text.lines().next().unwrap_or("");
        let dist = regex::Regex::new(r"^.*/(.*)\.conf")
            .expect("static regex")
            .replace(line, "$1")
            .into_owned();
        if !scratch.join(format!("{dist}.conf")).exists() {
            return Err(
                "build root broken caused by missing build conf. Please build without --noinit first"
                    .into(),
            );
        }
        b.dist = dist;
        b.dist_configs = scratch.display().to_string();
    }
    let configdir = if b.noinit {
        Some(b.dist_configs.clone())
    } else {
        r.configdir
            .clone()
            .or_else(|| Some(b.dist_configs.clone()).filter(|s| !s.is_empty()))
    };
    let hostarch = crate::util::hostarch();
    let mut cfg = read_config_dist(
        Some(&b.dist),
        Some(&b.archpath),
        configdir.as_deref(),
        &hostarch,
    )?;
    cfg.macros.push("%define opensuse_bs 0".into());
    let mut spec_cfg = cfg.spec_config();
    spec_cfg.macros = cfg.macros.clone();
    // queryconfig is called with the plain architecture as the arch path
    let qcfg = read_config_dist(
        Some(&b.dist),
        Some(&b.arch),
        configdir.as_deref(),
        &hostarch,
    )?;
    b.target_arch = qcfg.target.clone().unwrap_or_default();
    b.ccache_pkgs = qcfg
        .buildflags
        .iter()
        .filter_map(|f| f.split_once("useccache:").map(|(_, v)| v.to_string()))
        .collect();
    let kvm = b.vm.kind == "kvm";
    let vminstall: Vec<String> = if kvm {
        cfg.vminstall.clone()
    } else {
        Vec::new()
    };

    let localrepo = build_root.join("local/repos");
    let repo_arch = localrepo.join(&b.dist).join(&b.arch);
    let rpm_repo = repo_arch.join("RPMS");
    let srpm_repo = repo_arch.join("SRPMS");
    let order_dir = build_root.join("local/order");
    let pkg_path = build_root.join("local/sources").join(&b.dist);
    for d in [
        order_dir.clone(),
        repo_arch.join("logs/success"),
        repo_arch.join("logs/fail"),
        pkg_path.join("cache"),
        rpm_repo.clone(),
    ] {
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    if !b.skip_srcrpm {
        std::fs::create_dir_all(&srpm_repo).map_err(|e| e.to_string())?;
    }

    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let package_path = if Path::new(&b.packaging_dir).is_dir() && Path::new(".git").exists() {
        cwd
    } else if r.path.is_empty() {
        build_root.join("packages")
    } else {
        std::fs::canonicalize(&r.path).unwrap_or_else(|_| PathBuf::from(&r.path))
    };
    log::info(&format!(
        "start building packages from: {} ({})",
        package_path.display(),
        b.style
    ));
    let start_time = now_string();
    // depanneur keeps the newline of the command output
    let gbs_version = format!("{}\n", env!("CARGO_PKG_VERSION"));

    let mut po = r.prepare.clone();
    po.pkg_path = pkg_path.clone();
    po.srpm_repo_path = srpm_repo.clone();
    po.incremental = b.incremental;
    po.not_export_source = b.not_export_source;
    po.kvm = kvm;
    po.packaging_dir = b.packaging_dir.clone();
    phases.start("prepare sources");
    let prepared = prepare(&po, &spec_cfg, &package_path)?;
    if r.export_only {
        log::info("export done");
        return Ok(Outcome::Status(0));
    }

    let o = Arc::new(b);
    if r.clean_repos && repo_arch.exists() {
        log::info(&format!(
            "cleaning up local repo: {} ...",
            rpm_repo.display()
        ));
        for d in [
            rpm_repo.clone(),
            srpm_repo.clone(),
            repo_arch.join("logs/success"),
            repo_arch.join("logs/fail"),
        ] {
            clear_dir(&d);
        }
        log::info("updating local repo ...");
        createrepo(&o)?;
    }

    phases.start("repository metadata");
    log::info("retrieving repo metadata...");
    let mut local_cache = String::new();
    if rpm_repo.is_dir() {
        local_cache = match createdirdeps(&rpm_repo.display().to_string()) {
            Ok(t) => t + "D:\n",
            Err(e) => return Ok(Outcome::External(e)),
        };
    }
    // without --repository depanneur reads them from meta/local.yaml
    if o.package_repos.is_empty() && build_root.join("meta/local.yaml").exists() {
        return Ok(Outcome::External(
            "repositories come from local.yaml".into(),
        ));
    }
    let remote = match remote_cache(&o.package_repos, &build_root.join("local/cache"), fetcher)? {
        Ok(t) => t,
        Err(out) => return Ok(out),
    };
    let write_cache = |local: &str| {
        let _ = std::fs::write(order_dir.join(".repo.cache.local"), local);
        let _ = std::fs::write(order_dir.join(".repo.cache.remote"), &remote);
        let _ = std::fs::write(order_dir.join(".repo.cache"), format!("{local}{remote}"));
    };
    write_cache(&local_cache);

    phases.start("dependency resolution");
    log::info("parsing package data...");
    let (packs, sub_to_main) = parse_packs(&spec_cfg, &archs, &po.exclude, &prepared.packs);
    let mut to_build = packs.clone();
    let mut sub_to_main = sub_to_main;

    log::info("building repo metadata ...");
    let new_solver = |cache: &str| -> Result<Repo2, String> {
        let mut repo = refresh_repo(
            cache,
            &RefreshOptions {
                archs: &archs,
                exportfilter: &cfg.exportfilter,
                dofileprovides: !cfg.fileprovides.is_empty(),
                use_higher_deps: o.use_higher_deps,
            },
        )?;
        repo.index(&cfg.fileprovides);
        Ok(repo)
    };
    let mut solver = Solver::new(&cfg, new_solver(&format!("{local_cache}{remote}"))?);

    let resolve_skipped = |tb: &BTreeMap<String, PackInfo>| -> HashSet<String> {
        log::info("resolving skipped packages ...");
        let mut skipped = HashSet::new();
        for (name, p) in tb {
            let src = srpm_repo.join(format!("{name}-{}-{}.src.rpm", p.version, p.release));
            if src.is_file() {
                if r.overwrite {
                    log::info(&format!(
                        "*** overwriting {name}-{}-{} {} ***",
                        p.version, p.release, o.arch
                    ));
                } else {
                    log::info(&format!(
                        "skipping {name}-{}-{} {} ",
                        p.version, p.release, o.arch
                    ));
                    skipped.insert(name.clone());
                }
            }
        }
        skipped
    };
    let mut skipped: HashSet<String> = if !o.noinit && !o.incremental {
        resolve_skipped(&to_build)
    } else {
        HashSet::new()
    };

    log::info("package dependency resolving ...");
    let mut tmp_errors = expansion_errors(
        &mut solver,
        &spec_cfg,
        &to_build,
        to_build.keys().filter(|n| !skipped.contains(*n)),
        &vminstall,
    );
    let make_graph = |solver: &Solver,
                      tb: &BTreeMap<String, PackInfo>,
                      s2m: &BTreeMap<String, String>,
                      sk: &HashSet<String>|
     -> Result<(Graph, Vec<String>), String> {
        let raw = raw_deps(solver, &spec_cfg, tb, s2m, sk);
        let g = Graph::new(&raw, sk, &[]);
        match g.top_order() {
            Ok(order) => {
                log::info(&format!("there is no circle in {} packages", g.ddeps.len()));
                Ok((g, order))
            }
            Err(_) => {
                log::info(&format!(
                    "circle found in {} packages, exit...",
                    g.ddeps.len()
                ));
                Err(String::new())
            }
        }
    };
    let Ok((mut graph, mut order)) = make_graph(&solver, &to_build, &sub_to_main, &skipped) else {
        return Ok(Outcome::Status(1));
    };

    let bins = binary_list(r)?;
    if !bins.is_empty() {
        let (deps, rdeps) = transitive(&graph, &order);
        let mut tobuild: Vec<String> = Vec::new();
        for bn in bins.iter().filter(|s| !s.is_empty()) {
            let nb = ["-debuginfo", "-debugsource", "-docs"]
                .iter()
                .find_map(|suf| bn.strip_suffix(suf))
                .unwrap_or(bn);
            if let Some((name, _)) = packs
                .iter()
                .find(|(_, p)| p.subpacks.iter().any(|s| s == nb))
            {
                tobuild.push(name.clone());
            }
        }
        let mut all: BTreeSet<String> = BTreeSet::new();
        for t in &tobuild {
            if r.deps_build {
                all.extend(deps.get(t).cloned().unwrap_or_default());
            }
            if r.rdeps_build {
                all.extend(rdeps.get(t).cloned().unwrap_or_default());
            }
        }
        tobuild.extend(all);
        let final_specs: Vec<_> = tobuild
            .iter()
            .filter_map(|n| packs.get(n))
            .map(|p| super::prepare::SpecRef {
                filename: p.filename.clone(),
                project_base_path: p.project_base_path.clone().unwrap_or_default(),
            })
            .collect();
        let (tb, s2m) = parse_packs(&spec_cfg, &archs, &po.exclude, &final_specs);
        to_build = tb;
        sub_to_main = s2m;
        skipped = if !o.noinit && !o.incremental {
            resolve_skipped(&to_build)
        } else {
            HashSet::new()
        };
        tmp_errors = expansion_errors(
            &mut solver,
            &spec_cfg,
            &to_build,
            to_build.keys().filter(|n| !skipped.contains(*n)),
            &vminstall,
        );
        let Ok((g, od)) = make_graph(&solver, &to_build, &sub_to_main, &skipped) else {
            return Ok(Outcome::Status(1));
        };
        graph = g;
        order = od;
    }

    if to_build.is_empty() {
        log::warning("no available packages to build.");
    }
    if o.incremental && to_build.len() > 1 {
        return Err("incremental build only support building one package".into());
    }
    if o.noinit && to_build.len() > 1 {
        return Err("--noinit build only support building one package".into());
    }
    if !rpm_repo.exists() {
        log::info("creating repo...");
        createrepo(&o)?;
    }

    let order = if r.depanneur_order {
        order
    } else {
        by_critical_path(&order, &graph)
    };
    let mut sched = Scheduler::new(order, graph, to_build.len(), skipped.clone(), o.max_threads);
    sched.stop_on_failure = r.fail_fast || r.keepgoing_off;
    sched.tmp_expansion_errors = tmp_errors.keys().cloned().collect();
    if r.dryrun {
        // depanneur stops with status 1 once a package is ready to build;
        // it is checked before sudo here, so a dry run needs no password
        let mut probe = sched.clone();
        if matches!(probe.poll(&mut BTreeSet::new), Poll::Start(_)) {
            let todo: Vec<&str> = sched
                .build_order
                .iter()
                .filter(|n| !skipped.contains(*n))
                .map(String::as_str)
                .collect();
            log::info(&format!(
                "dry run: {} packages to build, in start order: {}",
                todo.len(),
                todo.join(" ")
            ));
            return Ok(Outcome::Status(1));
        }
    }

    let term = Arc::new(AtomicBool::new(false));
    let _ = install_interrupt_handlers(&term);
    let failed = Arc::new(AtomicBool::new(false));
    let _keep = SudoKeepalive::start(Arc::clone(&sudo), SUDO_PERIOD, Arc::clone(&failed))
        .map_err(|_| "sudo: failed to request passwd".to_string())?;
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    for i in 0..o.max_threads.max(1) {
        mount_source_check(&format!("{}.{i}", scratch_dir.display()), &mountinfo)?;
    }
    let shared = Arc::new(Mutex::new(Shared::default()));
    scan_local_repo(&o, &mut shared.lock().expect("shared"));

    let cleaned = Arc::new(Mutex::new(Vec::new()));
    let container = in_container();
    let job_of = {
        let o = Arc::clone(&o);
        let to_build = to_build.clone();
        let not_export = po.not_export.clone();
        let started = std::sync::atomic::AtomicUsize::new(0);
        let count = to_build.len().saturating_sub(skipped.len());
        move |name: &str, thread: usize| -> Option<Job> {
            let p = to_build.get(name)?;
            let mut job = Job {
                name: p.name.clone(),
                version: p.version.clone(),
                release: p.release.clone(),
                filename: p.filename.clone(),
                skipsrcrpm: truthy(p.skipsrcrpm.as_deref()),
                in_not_export_list: not_export.iter().any(|n| n == name),
                subpacks: p.subpacks.clone(),
                source: p.source.clone(),
                project_base_path: p.project_base_path.clone().unwrap_or_default(),
                index: started.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1,
                count,
                ..Job::default()
            };
            let scratch = PathBuf::from(format!("{}.{thread}", o.scratch_dir().display()));
            job.builddir_exists = builddir(&scratch, &job, false).exists();
            Some(job)
        }
    };
    let run_one = {
        let (o, sudo, shared, term, cleaned) = (
            Arc::clone(&o),
            Arc::clone(&sudo),
            Arc::clone(&shared),
            Arc::clone(&term),
            Arc::clone(&cleaned),
        );
        move |name: &str, thread: usize| -> i32 {
            let Some(job) = job_of(name, thread) else {
                return -1;
            };
            let prompt = || {
                let mut s = String::new();
                let _ = std::io::stdin().read_line(&mut s);
            };
            let env = Env {
                options: &o,
                sudo: sudo.as_ref(),
                shared: &shared,
                term: &term,
                cleaned: &cleaned,
                prompt: &prompt,
                in_container: container,
            };
            worker(&env, &job, thread)
        }
    };

    let messages = Mutex::new(tmp_errors.clone());
    let final_status;
    if o.noinit || o.incremental {
        phases.start("builds");
        let ret = to_build.keys().next().map_or(0, |n| run_one(n, 0));
        final_status = ret;
        let built = shared.lock().expect("shared").packages_built;
        update_repo(&o, built)?;
        phases.end();
        print_timing(&phases, &shared, run_started);
        report(
            &o,
            r,
            &start_time,
            &gbs_version,
            &to_build,
            &skipped,
            &prepared,
            &messages,
            &shared,
        );
        return Ok(Outcome::Status(final_status));
    }

    let mut refresh = || -> BTreeSet<String> {
        let local = createdirdeps(&rpm_repo.display().to_string()).map(|t| t + "D:\n");
        let Ok(local) = local else {
            log::warning("could not read the local repository");
            return messages.lock().expect("messages").keys().cloned().collect();
        };
        write_cache(&local);
        let Ok(repo) = new_solver(&format!("{local}{remote}")) else {
            return messages.lock().expect("messages").keys().cloned().collect();
        };
        let mut s = Solver::new(&cfg, repo);
        let old: Vec<String> = messages.lock().expect("messages").keys().cloned().collect();
        let now = expansion_errors(&mut s, &spec_cfg, &to_build, old.iter(), &vminstall);
        let names = now.keys().cloned().collect();
        *messages.lock().expect("messages") = now;
        names
    };
    let runner: Arc<super::schedule::Runner> = Arc::new(run_one);
    phases.start("builds");
    let _ = execute(&mut sched, runner, &mut refresh, &term);

    let built = shared.lock().expect("shared").packages_built;
    update_repo(&o, built)?;
    phases.end();
    print_timing(&phases, &shared, run_started);
    let status = report(
        &o,
        r,
        &start_time,
        &gbs_version,
        &to_build,
        &skipped,
        &prepared,
        &messages,
        &shared,
    );
    Ok(Outcome::Status(status))
}

type Repo2 = super::depsolve::Repo;

fn print_timing(phases: &Phases, shared: &Mutex<Shared>, started: std::time::Instant) {
    let packs = shared.lock().map(|s| s.timings.clone()).unwrap_or_default();
    for line in summary(phases.list(), &packs, started.elapsed()) {
        log::info(&line);
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    o: &BuildOptions,
    r: &BuildRun,
    start_time: &str,
    gbs_version: &str,
    to_build: &BTreeMap<String, PackInfo>,
    skipped: &HashSet<String>,
    prepared: &super::prepare::Prepared,
    messages: &Mutex<Messages>,
    shared: &Mutex<Shared>,
) -> i32 {
    let input = ReportInput {
        start_time: start_time.to_string(),
        gbs_version: gbs_version.to_string(),
        to_build: to_build
            .iter()
            .map(|(n, p)| (n.clone(), p.project_base_path.clone().unwrap_or_default()))
            .collect(),
        skipped: skipped.len(),
        export_errors: prepared.export_errors.clone(),
        expansion_errors: messages.lock().expect("messages").clone(),
    };
    build_report(o, &input, &shared.lock().expect("shared"), &r.template_file)
}
