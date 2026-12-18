//! Reads a depanneur command line into a [`BuildRun`], so that `gbs build`
//! can run the port with exactly the arguments it would give the Perl tool.
//! Anything the port does not handle comes back as a reason to run Perl.
use super::build::BuildRun;
use super::buildcmd::{online_cpus, BuildOptions, VmOptions};
use super::prepare::{read_not_export, PrepareOptions};
use std::path::{Path, PathBuf};

/// The not-export list depanneur reads.
const NOT_EXPORT_FILE: &str = "/usr/share/depanneur/not-export";
const REPORT_TEMPLATE: &str = "/usr/share/depanneur/build-report.tmpl";

/// Real user and group ids from `/proc/self/status`.
fn ids() -> Option<(u32, u32)> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |key: &str| -> Option<u32> {
        text.lines()
            .find_map(|l| l.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    Some((field("Uid:")?, field("Gid:")?))
}

/// Parses `args` (without the program name).
///
/// # Errors
/// The reason why the Perl tool has to run instead.
#[allow(clippy::too_many_lines)]
pub fn parse(args: &[String], build_root: &Path) -> Result<BuildRun, String> {
    let mut b = BuildOptions {
        arch: "i586".into(),
        dist: "tizen".into(),
        build_root: build_root.to_path_buf(),
        max_threads: 1,
        online_cpus: online_cpus(),
        style: "git".into(),
        packaging_dir: "packaging".into(),
        rebuild_count: "1".into(),
        vm: VmOptions::default(),
        ..BuildOptions::default()
    };
    let mut p = PrepareOptions {
        commit: "HEAD".into(),
        packaging_dir: "packaging".into(),
        threads: online_cpus(),
        ..PrepareOptions::default()
    };
    let mut r = BuildRun {
        template_file: PathBuf::from(REPORT_TEMPLATE),
        // GBS_SCHEDULE=depanneur keeps depanneur's order (dependencies first, then names)
        depanneur_order: std::env::var("GBS_SCHEDULE").as_deref() == Ok("depanneur"),
        ..BuildRun::default()
    };
    let mut exclude_file = build_root.join("meta/exclude").display().to_string();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        let Some(opt) = a.strip_prefix("--") else {
            return Err(format!("argument {a} (obs style)"));
        };
        let (name, inline) = match opt.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (opt, None),
        };
        let mut value = || -> Result<String, String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            let v = args
                .get(i)
                .cloned()
                .ok_or_else(|| format!("option {name} needs a value"))?;
            i += 1;
            Ok(v)
        };
        match name {
            "repository" => b.package_repos.push(value()?),
            "arch" => b.arch = value()?,
            "dist" => b.dist = value()?,
            "configdir" => b.dist_configs = value()?,
            "clean" => b.clean = true,
            "clean-once" => b.cleanonce = true,
            "exclude" => p.exclude.push(value()?),
            "exclude-from-file" => exclude_file = value()?,
            "commit" => p.commit = value()?,
            "spec-commit" => p.spec_commit = value()?,
            "include-all" => p.include_all = true,
            "upstream-branch" => p.upstream_branch = value()?,
            "upstream-tag" => p.upstream_tag = value()?,
            "fallback-to-native" => p.fallback_to_native = true,
            "squash-patches-until" => p.squash_patches_until = value()?,
            "no-patch-export" => p.no_patch_export = true,
            "packaging-dir" => {
                let v = value()?;
                b.packaging_dir.clone_from(&v);
                p.packaging_dir = v;
            }
            "binary-list" => r.binary_list = value()?,
            "binary-from-file" => r.binary_from_file = value()?,
            "style" => b.style = value()?,
            "path" => r.path = value()?,
            "deps" => r.deps_build = true,
            "rdeps" => r.rdeps_build = true,
            "dryrun" => r.dryrun = true,
            "keepgoing" => r.keepgoing_off = value()? == "off",
            "fail-fast" => r.fail_fast = true,
            "overwrite" => r.overwrite = true,
            "debug" => p.debug = true,
            "incremental" => b.incremental = true,
            "no-configure" => b.run_configure = true,
            "threads" => {
                let v = value()?;
                b.max_threads = v
                    .parse::<i64>()
                    .ok()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| format!("--threads={v}"))?;
            }
            "extra-packs" => b.extra_packs = value()?,
            "ccache" => b.ccache = true,
            "pkg-ccache" => b.pkg_ccache = value()?,
            "icecream" => b.icecream = value()?,
            "noinit" => b.noinit = true,
            "keep-packs" => b.keep_packs = true,
            "thread-export" => p.thread_export = true,
            "use-higher-deps" => b.use_higher_deps = true,
            "not-export-source" => b.not_export_source = true,
            "define" => b.defines.push(value()?),
            "spec" => p.arg_spec = value()?,
            "clean-repos" => r.clean_repos = true,
            "baselibs" => b.create_baselibs = true,
            "skip-srcrpm" => b.skip_srcrpm = true,
            "vm-type" => b.vm.kind = value()?,
            "vm-memory" => b.vm.memory = value()?,
            "vm-disk" => b.vm.disk = value()?,
            "vm-diskfilesystem" => b.vm.disk_filesystem = value()?,
            "vm-initrd" => b.vm.initrd = value()?,
            "vm-kernel" => b.vm.kernel = value()?,
            "vm-swap" => b.vm.swap = value()?,
            "disable-debuginfo" => b.disable_debuginfo = true,
            "export-only" => r.export_only = true,
            "preordered-list" => r.preordered_list = value()?,
            "profiling" => r.profiling = value()?,
            "with-submodules" => p.with_submodules = true,
            "release" => b.release_tag = value()?,
            "nocumulate" => b.nocumulate = true,
            "failures-to-rebuild" => b.failures_to_rebuild = value()?,
            "rebuild-count" => b.rebuild_count = value()?,
            other => return Err(format!("option --{other}")),
        }
    }
    if b.dist_configs.is_empty() {
        b.dist_configs = build_root.join("meta/dist").display().to_string();
        r.configdir = None;
    } else {
        r.configdir = Some(b.dist_configs.clone());
    }
    // the lines of the exclude file replace the command line list
    if !exclude_file.is_empty() {
        if let Ok(t) = std::fs::read_to_string(&exclude_file) {
            p.exclude = t.lines().map(str::to_string).collect();
        }
    }
    if !b.incremental && b.style == "git" {
        p.not_export = read_not_export(Path::new(NOT_EXPORT_FILE));
    }
    b.uid_gid = ids().filter(|(u, g)| *u != 0 && *g != 0);
    r.build = b;
    r.prepare = p;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn options_land_in_the_run() {
        let r = parse(
            &words("--arch=x86_64 --dist=d --repository=/a --repository=/b --threads=3 --fail-fast --keepgoing=off --exclude=x --binary-list=a,b --deps --commit=abc --packaging-dir=pk --define=%x_1"),
            Path::new("/nonexistent-root"),
        )
        .expect("parse");
        assert_eq!(r.build.arch, "x86_64");
        assert_eq!(r.build.package_repos, ["/a", "/b"]);
        assert_eq!(r.build.max_threads, 3);
        assert!(r.fail_fast && r.keepgoing_off && r.deps_build);
        assert_eq!(r.binary_list, "a,b");
        assert_eq!(r.prepare.commit, "abc");
        assert_eq!(r.prepare.exclude, ["x"]);
        assert_eq!(r.build.packaging_dir, "pk");
        assert_eq!(r.build.defines, ["%x_1"]);
        assert_eq!(r.build.dist_configs, "/nonexistent-root/meta/dist");
    }

    #[test]
    fn value_may_follow_as_next_word() {
        let r = parse(&words("--arch armv7l --path /src"), Path::new("/n")).expect("parse");
        assert_eq!((r.build.arch.as_str(), r.path.as_str()), ("armv7l", "/src"));
    }

    #[test]
    fn unknown_options_and_obs_style_go_to_perl() {
        assert!(parse(&words("--arch=x86_64 --frobnicate"), Path::new("/n")).is_err());
        assert!(parse(&words("--arch=x86_64 pkg.spec"), Path::new("/n")).is_err());
        assert!(parse(&words("--threads=0"), Path::new("/n")).is_err());
        assert!(parse(&words("--arch"), Path::new("/n")).is_err());
    }
}
