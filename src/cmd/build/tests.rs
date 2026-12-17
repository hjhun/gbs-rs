use super::*;

fn conf() -> Config {
    Config::from_files(vec![]).unwrap()
}

fn opts(a: BuildArgs) -> Result<Vec<String>> {
    tuning_opts(&conf(), &a, None, false)
}

fn base() -> BuildArgs {
    BuildArgs {
        style: "git".into(),
        threads: 1,
        rebuild_count: 1,
        ..BuildArgs::default()
    }
}

#[test]
fn defaults() {
    assert_eq!(
        opts(base()).unwrap(),
        ["--style=git", "--threads=1", "--packaging-dir=packaging"]
    );
}

#[test]
fn values_with_shell_metacharacters_stay_literal() {
    let a = BuildArgs {
        failures_to_rebuild: "a b | $(id)".into(),
        ..base()
    };
    assert!(opts(a)
        .unwrap()
        .contains(&"--failures-to-rebuild=a b|$(id)".to_string()));
}

#[test]
fn noinit_argv() {
    let a = BuildArgs {
        noinit: true,
        define: vec!["x $(touch pwn)".into()],
        spec_check: "off".into(),
        ..base()
    };
    let arch = util::hostarch();
    let profile = Profile::default();
    let env = BuildEnv {
        debug: false,
        explicit_conf: None,
        arch: &arch,
        profile: &profile,
    };
    let argv = depanneur_argv(&conf(), &a, &env, None, Path::new("/w d")).unwrap();
    assert!(argv.contains(&"--define=x $(touch pwn)".to_string()));
    assert!(argv.contains(&"--path=/w d".to_string()));
    assert!(argv.contains(&"--noinit".to_string()));
}

#[test]
fn missing_files_are_errors() {
    assert!(opts(BuildArgs {
        binary_from_file: Some("/nope".into()),
        ..base()
    })
    .is_err());
    assert!(opts(BuildArgs {
        package_from_file: Some("/nope".into()),
        ..base()
    })
    .is_err());
    assert!(opts(BuildArgs {
        kvm: true,
        vm_initrd: "/nope".into(),
        ..base()
    })
    .is_err());
    assert!(opts(BuildArgs {
        kvm: true,
        vm_initrd: "/".into(),
        vm_kernel: "/nope".into(),
        ..base()
    })
    .is_err());
}

#[test]
fn package_list_resolves_binary_names() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("packaging")).unwrap();
    std::fs::write(d.path().join("packaging/x.spec"), "Name: foo\n").unwrap();
    let a = BuildArgs {
        package_list: s(d.path()),
        include_all: true,
        binary_list: "bar".into(),
        ..base()
    };
    assert!(opts(a)
        .unwrap()
        .contains(&"--binary-list=bar,foo".to_string()));
}

#[test]
fn arch_validation() {
    assert!(resolve_arch(Some("armv7l")).is_ok());
    assert!(resolve_arch(Some("pdp11")).is_err());
    assert_eq!(personality("i586"), Some("linux32"));
    assert_eq!(personality("ppc"), Some("powerpc32"));
    assert_eq!(personality("s390"), Some("s390"));
    assert_eq!(personality("aarch64"), None);
}

#[test]
fn buildroot_substitution() {
    let p = Profile {
        name: "profile.a b".into(),
        ..Profile::default()
    };
    assert_eq!(
        base_buildroot(&conf(), Some("/r/${profile}"), &p).unwrap(),
        "/r/profile.a_b"
    );
    assert!(base_buildroot(&conf(), Some("/r/${bogus}"), &p).is_err());
}

#[test]
fn repo_options() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("c.ini");
    std::fs::write(&f, format!("[general]\ntmpdir = {}\n", d.path().display())).unwrap();
    let c = Config::from_files(vec![f]).unwrap();
    let p = Profile {
        name: "profile.t-x".into(),
        ..Profile::default()
    };
    let dist = d.path().join("in.conf");
    std::fs::write(&dist, "x").unwrap();
    let repos = vec![s(d.path()), "/does/not/exist".to_string()];
    let got = repo_and_conf_opts(&c, &p, "x86_64", &repos, Some(&s(&dist)), false).unwrap();
    assert_eq!(got[0], format!("--repository={}", d.path().display()));
    assert_eq!(got[1], "--dist=t_x");
    assert!(repo_and_conf_opts(&c, &p, "x86_64", &[], None, false).is_err());
    assert!(repo_and_conf_opts(&c, &p, "x86_64", &repos, None, false).is_err());
    assert!(repo_and_conf_opts(&c, &p, "x86_64", &repos, Some("/nope.conf"), false).is_err());
}

#[test]
fn strict_spec_check() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("packaging")).unwrap();
    std::fs::write(d.path().join("packaging/x.spec"), "%post\nmknod a\n").unwrap();
    let mode = |m: &str| {
        check_specs(
            &conf(),
            &BuildArgs {
                spec_check: m.into(),
                ..base()
            },
            d.path(),
        )
    };
    assert!(mode("strict").is_err());
    assert!(mode("warn").is_ok() && mode("off").is_ok());
}

#[test]
fn single_target_without_worktree_option() {
    let t = targets(&base(), Path::new("/w"), "/r/").unwrap();
    assert_eq!(
        (t.len(), t[0].buildroot.as_str(), t[0].is_main),
        (1, "/r/", true)
    );
    assert!(targets(
        &BuildArgs {
            worktree: vec!["/nope".into()],
            ..base()
        },
        Path::new("/w"),
        "/r/"
    )
    .is_err());
}
