use super::*;
use clap::CommandFactory;

fn parse(args: &[&str]) -> Command {
    Cli::try_parse_from(std::iter::once("gbs").chain(args.iter().copied()))
        .unwrap()
        .command
}

#[test]
fn definition_is_valid() {
    Cli::command().debug_assert();
}

#[test]
fn legacy_aliases() {
    for (alias, rest) in [
        ("im", vec![]),
        ("ex", vec![]),
        ("lb", vec![]),
        ("cr", vec!["-K", "x"]),
        ("rb", vec![]),
        ("chr", vec!["/r"]),
        ("ch", vec![]),
        ("sr", vec![]),
        ("cl", vec!["u"]),
        ("tqb", vec![]),
    ] {
        let mut v = vec![alias];
        v.extend(rest);
        parse(&v);
    }
}

#[test]
fn abbreviated_long_option() {
    let Command::Build(a) = parse(&["build", "--incr"]) else {
        panic!()
    };
    assert!(a.incremental);
}

#[test]
fn spec_must_be_a_file_name() {
    assert!(Cli::try_parse_from(["gbs", "export", "--spec", "a/b.spec"]).is_err());
}

#[test]
fn devel_takes_optional_gitdir_before_action() {
    let Command::Devel(mut a) = parse(&["devel", "/some/dir", "start"]) else {
        panic!()
    };
    resolve_devel(&mut a).unwrap();
    assert_eq!(
        (a.action.as_str(), a.gitdir.as_path()),
        ("start", Path::new("/some/dir"))
    );
    let Command::Devel(mut a) = parse(&["devel", "bogus"]) else {
        panic!()
    };
    assert!(resolve_devel(&mut a).is_err());
}
