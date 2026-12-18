//! The in-process depanneur behind a personality wrapper (`linux32 depanneur ...`):
//! gbs-rs starts itself again under the wrapper instead of handing the build to Perl.
use gbs_rs::cmd::build::native_build_wrapped;
use std::path::Path;
use std::process::Command;

fn exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_gbs-rs"))
}

fn words(v: &[&str]) -> Vec<String> {
    v.iter().map(ToString::to_string).collect()
}

#[test]
fn input_the_port_does_not_handle_is_handed_back_to_depanneur() {
    let d = tempfile::tempdir().unwrap();
    let argv = words(&["/usr/bin/depanneur", "--some-unknown-option"]);
    // `env` stands in for linux32: it only runs the rest of the command
    assert_eq!(
        native_build_wrapped(&words(&["env"]), &argv, d.path(), exe()),
        None
    );
}

#[test]
fn the_child_reports_the_build_status_itself() {
    let d = tempfile::tempdir().unwrap();
    let argv = words(&["/usr/bin/depanneur", "--arch=no-such-arch", "--style=git"]);
    assert_eq!(
        native_build_wrapped(&words(&["env"]), &argv, d.path(), exe()),
        Some(1)
    );
}

#[test]
fn linux32_starts_the_native_child() {
    if Command::new("linux32")
        .arg("true")
        .status()
        .map_or(true, |s| !s.success())
    {
        eprintln!("skip: needs linux32");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let argv = words(&["/usr/bin/depanneur", "--arch=no-such-arch", "--style=git"]);
    // the native port answers (status 1 for the unknown arch), not depanneur
    assert_eq!(
        native_build_wrapped(&words(&["linux32"]), &argv, d.path(), exe()),
        Some(1)
    );
}
