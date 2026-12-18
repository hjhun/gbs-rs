//! In-process port of the pieces of depanneur and the OBS `build` Perl
//! helpers that `gbs depends` needs. Each submodule mirrors one Perl routine
//! and is checked against the Perl original by the parity tests.
pub mod argv;
pub mod build;
pub mod buildcmd;
pub mod buildconf;
pub mod depends;
pub mod depsolve;
pub mod dirdeps;
pub mod expanddeps;
pub mod graph;
pub mod initskip;
pub mod mounts;
pub mod prefetch;
pub mod prepare;
pub mod repocache;
pub mod repomd;
pub mod report;
pub mod results;
pub mod rpmexpr;
pub mod rpmlist;
pub mod rpmspec;
pub mod rpmver;
pub mod runner;
pub mod schedule;
pub mod timing;
pub mod xml;

/// Architectures a build for `arch` may use, most specific first
/// (`%archpolicies` in depanneur, from sat-solver poolarch.c).
#[must_use]
pub fn arch_policy(arch: &str) -> Option<Vec<String>> {
    let l: &[&str] = match arch {
        "x86_64" => &["x86_64", "i686", "i586", "i486", "i386", "noarch"],
        "i586" => &["i686", "i586", "i486", "i386", "noarch"],
        "aarch64" => &["aarch64", "noarch"],
        "aarch64ilp32" => &["aarch64ilp32", "noarch"],
        "aarch64_ilp32" => &["aarch64_ilp32", "noarch"],
        "armv7hl" => &["armv7hl", "noarch"],
        "armv7l" => &[
            "armv7l",
            "armv7el",
            "armv6l",
            "armv5tejl",
            "armv5tel",
            "armv5l",
            "armv4tl",
            "armv4l",
            "armv3l",
            "noarch",
        ],
        "armv6l" => &[
            "armv6l",
            "armv5tejl",
            "armv5tel",
            "armv5l",
            "armv4tl",
            "armv4l",
            "armv3l",
            "noarch",
        ],
        "mips" => &["mips", "noarch"],
        "mipsel" => &["mipsel", "noarch"],
        "riscv32" | "riscv64" => &["riscv64", "noarch"],
        _ => return None,
    };
    Some(l.iter().map(|s| (*s).to_string()).collect())
}
