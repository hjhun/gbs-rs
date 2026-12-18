//! One package from start to finish (`build_package` and `worker_thread`
//! of depanneur), plus the process-level pieces around a build: the `sudo`
//! keep-alive and the interrupt handling.
use super::buildcmd::{build_invocation, BuildOptions, Job};
use super::initskip;
use super::mounts::{
    builddir, cleanup_build_root_mounts, in_container, mount_incremental, mount_not_export,
    unmount_source,
};
use super::results::{finish_package, Shared, Sudo};
use super::rpmlist;
use super::timing::{InitMode, PackageTiming};
use crate::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a build needs from its surroundings.
pub struct Env<'a> {
    pub options: &'a BuildOptions,
    pub sudo: &'a dyn Sudo,
    pub shared: &'a Mutex<Shared>,
    /// Set by an interrupt; no new build starts once it is set.
    pub term: &'a AtomicBool,
    /// Workers whose build root was cleaned already (`--clean-once`).
    pub cleaned: &'a Mutex<Vec<usize>>,
    /// Waits for the user (after a failed unmount).
    pub prompt: &'a dyn Fn(),
    /// `cleanup_build_root_mounts` also removes device bind mounts.
    pub in_container: bool,
}

/// `build_package`: returns 0 for success, 1 for a failed build and -1 when
/// the build could not even start.
#[must_use]
pub fn build_package(env: &Env, job: &Job, thread: usize) -> i32 {
    let o = env.options;
    if env.term.load(Ordering::SeqCst) {
        return -1;
    }
    let started = std::time::Instant::now();
    let mut inv = {
        let mut cleaned = env.cleaned.lock().expect("cleaned list");
        build_invocation(o, job, thread, &mut cleaned)
    };
    let init = initskip::plan(o, job, &inv, thread);
    init.apply(&mut inv);
    let mut init_mode = if init.skip {
        InitMode::Skipped
    } else {
        InitMode::Original
    };
    if !init.skip {
        if let Some(list) = rpmlist::prepare(o, &inv, thread) {
            rpmlist::apply(&mut inv, &list);
            init_mode = InitMode::NativeList;
        }
    }
    let position = if job.count > 0 {
        format!("[{}/{}] ", job.index, job.count)
    } else {
        String::new()
    };
    log::info(&format!(
        "*** {position}building {}-{}-{} {} {} (worker: {thread}) ***",
        job.name, job.version, job.release, o.arch, o.dist
    ));
    let run = |words: &[String]| -> i32 {
        if inv.quiet {
            env.sudo.run_quiet(words)
        } else {
            env.sudo.run(words)
        }
    };
    if o.incremental {
        log::info("doing incremental build");
        if let Some(pre) = &inv.pre {
            if run(pre) != 0 {
                return -1;
            }
        }
        mount_incremental(o, job, &inv.scratch, env.sudo);
    }
    if inv.not_ex {
        mount_not_export(o, job, &inv.scratch, env.sudo);
    }
    let setup = started.elapsed();
    let build_started = std::time::Instant::now();
    let ret = run(&inv.main);
    let build = build_started.elapsed();
    init.record(&inv);
    if o.incremental {
        unmount_source(
            o,
            job,
            &builddir(&inv.scratch, job, false),
            env.sudo,
            env.prompt,
        );
    }
    if inv.not_ex {
        unmount_source(
            o,
            job,
            &builddir(&inv.scratch, job, true),
            env.sudo,
            env.prompt,
        );
    }
    let status = finish_package(o, job, &inv, ret, env.sudo, env.shared);
    if let Ok(mut s) = env.shared.lock() {
        s.timings.push(PackageTiming {
            name: job.name.clone(),
            status,
            init: init_mode,
            setup,
            build,
        });
    }
    status
}

/// `worker_thread` without the shared bookkeeping (see
/// [`super::schedule::Scheduler::finish`]): build, then clear the mounts the
/// build root may still hold.
#[must_use]
pub fn worker(env: &Env, job: &Job, thread: usize) -> i32 {
    let status = build_package(env, job, thread);
    cleanup_build_root_mounts(env.options, thread, env.in_container, env.sudo);
    status
}

impl Env<'_> {
    /// The default for `in_container`.
    #[must_use]
    pub fn detect_container() -> bool {
        in_container()
    }
}

/// Seconds between two `sudo` refreshes (`SUDOV_PERIOD`).
pub const SUDO_PERIOD: Duration = Duration::from_secs(3 * 60);

/// Keeps the `sudo` timestamp fresh while a build runs, like depanneur's
/// ALRM handler: one refresh right away, then one per period.
pub struct SudoKeepalive {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SudoKeepalive {
    /// # Errors
    /// Fails when the first refresh does (the user could not authenticate).
    pub fn start(
        sudo: Arc<dyn Sudo>,
        period: Duration,
        failed: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let echo = ["/bin/echo".to_string(), "-n".to_string()];
        if sudo.run(&echo) != 0 {
            return Err("sudo: failed to request passwd".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let tick = Duration::from_millis(50).min(period);
            let mut waited = Duration::ZERO;
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(tick);
                waited += tick;
                if waited >= period {
                    waited = Duration::ZERO;
                    if sudo.run(&echo) != 0 {
                        failed.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        });
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for SudoKeepalive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Sets `term` on SIGINT and SIGTERM (`$TERM` in depanneur).
///
/// # Errors
/// Fails when the handlers cannot be installed.
pub fn install_interrupt_handlers(term: &Arc<AtomicBool>) -> std::io::Result<()> {
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(sig, Arc::clone(term))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::mounts::tests::Recorder;
    use super::*;

    fn options(root: &std::path::Path) -> BuildOptions {
        BuildOptions {
            arch: "x86_64".into(),
            archpath: "x86_64".into(),
            dist: "d".into(),
            dist_configs: "/c".into(),
            build_root: root.to_path_buf(),
            max_threads: 1,
            online_cpus: 4,
            rebuild_count: "1".into(),
            style: "git".into(),
            packaging_dir: "packaging".into(),
            ..BuildOptions::default()
        }
    }

    fn job() -> Job {
        Job {
            name: "p".into(),
            version: "1".into(),
            release: "1".into(),
            filename: "/src/p/packaging/p.spec".into(),
            project_base_path: "/src/p".into(),
            ..Job::default()
        }
    }

    fn run(o: &BuildOptions, sudo: &Recorder, term: bool) -> i32 {
        let shared = Mutex::new(Shared::default());
        let cleaned = Mutex::new(Vec::new());
        let term = AtomicBool::new(term);
        let env = Env {
            options: o,
            sudo,
            shared: &shared,
            term: &term,
            cleaned: &cleaned,
            prompt: &|| {},
            in_container: false,
        };
        build_package(&env, &job(), 0)
    }

    #[test]
    fn an_interrupted_build_starts_nothing() {
        let t = tempfile::tempdir().expect("tmp");
        let sudo = Recorder::new(|_, _| false);
        assert_eq!(run(&options(t.path()), &sudo, true), -1);
        assert!(sudo.calls().is_empty());
    }

    #[test]
    fn a_failed_incremental_preparation_mounts_nothing() {
        let t = tempfile::tempdir().expect("tmp");
        let mut o = options(t.path());
        o.incremental = true;
        let sudo = Recorder::new(|a, _| a[0] == "/usr/bin/build");
        assert_eq!(run(&o, &sudo, false), -1);
        let calls = sudo.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].contains("--no-build"));
    }

    #[test]
    fn a_failed_build_keeps_its_state_and_unmounts() {
        let t = tempfile::tempdir().expect("tmp");
        let mut o = options(t.path());
        o.incremental = true;
        let sudo = Recorder::new(|a, _| {
            a[0] == "/usr/bin/build" && !a.contains(&"--no-build".to_string())
        });
        assert_eq!(run(&o, &sudo, false), 1);
        let calls = sudo.calls();
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("/bin/mount -o bind /src/p")),
            "{calls:?}"
        );
        assert!(
            calls.iter().any(|c| c.starts_with("/bin/umount -l ")),
            "{calls:?}"
        );
    }

    #[test]
    fn an_interrupt_sets_the_term_flag() {
        let term = Arc::new(AtomicBool::new(false));
        install_interrupt_handlers(&term).expect("handlers");
        signal_hook::low_level::raise(signal_hook::consts::SIGTERM).expect("raise");
        for _ in 0..40 {
            if term.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(term.load(Ordering::SeqCst));
    }

    #[test]
    fn the_keepalive_reports_a_sudo_that_stops_working() {
        let sudo: Arc<dyn Sudo> = Arc::new(Recorder::new(|_, n| n >= 2));
        let failed = Arc::new(AtomicBool::new(false));
        let keep = SudoKeepalive::start(sudo, Duration::from_millis(100), Arc::clone(&failed))
            .expect("first");
        for _ in 0..40 {
            if failed.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(failed.load(Ordering::SeqCst));
        drop(keep);
        let bad: Arc<dyn Sudo> = Arc::new(Recorder::new(|_, _| true));
        assert!(SudoKeepalive::start(bad, SUDO_PERIOD, Arc::new(AtomicBool::new(false))).is_err());
    }
}
