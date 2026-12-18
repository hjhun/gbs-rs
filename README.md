# gbs-rs

A Rust port of [`gbs`](https://source.tizen.org/documentation/reference/git-build-system),
the Tizen git build system command line tool (ported from gbs 2.1.1).

`gbs-rs` has the same sub-commands and options as `gbs`, reads the same
`~/.gbs.conf`, and runs as one native binary with no Python runtime
(start-up is about 20 ms instead of about 310 ms). It is written in safe Rust
(`#![forbid(unsafe_code)]`) and never builds shell command lines: external
tools receive an argument vector, so `$`, quotes and `(` in option values stay
literal.

Added on top of gbs: a **shared RPM store** (`~/GBS-RPM`) so that several build
roots download each binary package only once (`gbs-rs rpm-store status|migrate|prune`).
See [docs/rpm-store.md](docs/rpm-store.md).

## Status

Every sub-command is ported. Some external programs are still called:

| Tool | Status |
|---|---|
| `osc` | replaced by direct OBS REST calls over `curl` (only tested with a fake curl) |
| `repo` | replaced by a manifest parser plus parallel `git` clones; the manifest repository comes from `GBS_MANIFEST_URL` because the old default URL is dead (use e.g. `ssh://<user>@review.tizen.org:29418/scm/manifest`) |
| `git-buildpackage-rpm` (export) | replaced for native packages and plain upstream-branch packages; byte-identical to gbp on 8 real repos. Squash/orphan packaging, merge commits, non-ASCII or `gbp-rpm:` commits, existing Patch tags, pristine-tar, submodules and work-tree export still use gbp. `GBS_GBP=external` forces gbp. |
| `git-rpm-ch` (changelog) | replaced; output identical to gbp on the parity cases. gbp.conf with real settings, a spec used as changelog, a header revision that is not a commit and unparsable sections still use gbp. `GBS_GBP=external` forces gbp. |
| `git-import-srpm` (import of `.src.rpm`) | replaced (unpacking via `rpm2cpio`/`cpio`, tags, branches, spec patch import). Native/orphan packaging, zip or compressed/unapplied patches, unusual `%patch` options, `gbp-` tags, bare repos and CRLF specs still use gbp. |
| other gbp tools (`git-import-orig-rpm`, devel, clone, pull) | still external |
| `depanneur` (`depends`) | replaced for git-style trees with rpm repositories; XML output identical to the Perl tool on the tested trees. `local.yaml` repositories, other styles, non-rpm packages and dependency cycles still use depanneur. `GBS_DEPANNEUR=external` forces depanneur. `gbs build` runs in process by default (checked with real root builds on x86_64; unsupported options fall back to depanneur). It also skips the build-root initialization when nothing it depends on changed (`GBS_INIT_SKIP=0` disables) and expands the build requirements itself, handing the list to `/usr/bin/build --rpmlist` (`GBS_RPMLIST=0` disables), downloads those packages in parallel (`GBS_PREFETCH_JOBS`) and prints a timing summary at the end. The OBS `build` script itself stays external; `mic` is still external |
| `curl`, `git`, `rpm`, ... | C programs, kept on purpose |

See [docs/standalone-plan.md](docs/standalone-plan.md) for the plan and why the
rest was left out.

## Install

### apt repository (Ubuntu 24.04 or newer)

Register the signed repository once; `apt upgrade` then picks up new
releases:

```
curl -fsSL https://hjhun.github.io/gbs-rs/gbs-rs.gpg |
    sudo tee /usr/share/keyrings/gbs-rs.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/gbs-rs.gpg] https://hjhun.github.io/gbs-rs stable main" |
    sudo tee /etc/apt/sources.list.d/gbs-rs.list
sudo apt update && sudo apt install gbs-rs
```

The repository key is `92C5312F274ECD04F5A07AEB2D0CA91EEC4E2FF6`
(`gpg --show-keys /usr/share/keyrings/gbs-rs.gpg`).

### Debian package (Ubuntu 24.04 or newer)

Download `gbs-rs_<version>_amd64.deb` or `..._arm64.deb` and `SHA256SUMS`
from the [Releases](https://github.com/hjhun/gbs-rs/releases) page, check the
file and install it:

```
v=2.1.1-8
cd /tmp
curl -fLO https://github.com/hjhun/gbs-rs/releases/download/v$v/gbs-rs_${v}_amd64.deb
curl -fLO https://github.com/hjhun/gbs-rs/releases/download/v$v/SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
sudo apt install ./gbs-rs_${v}_amd64.deb
```

Keep the file in a directory every user can read, such as `/tmp`. apt reads
local packages as its `_apt` user; it cannot enter a home directory that
is closed to other users (the Ubuntu default), so it falls back to root and
prints "N: Download is performed unsandboxed as root".

The package depends on the Tizen tools (`depanneur`, `git-buildpackage-rpm`,
`librpm-tizen`), the same set as `gbs`, so the Tizen tools apt repository must
be configured. It needs glibc 2.39 or newer. The binary is `/usr/bin/gbs-rs`;
it installs next to `gbs`. See [docs/packaging.md](docs/packaging.md).

### From source

Requirements: a Rust toolchain, and for `gbs-rs build` the same host tools as
`gbs` (`depanneur`, obs-build, `git`, `rpm`, `curl`, `sudo`).

```
cargo build --release          # target/release/gbs-rs
cargo install --path .         # installs gbs-rs into ~/.cargo/bin
```

`mapping.conf` (used by `--full-build` / `--deps-build`) is read from
`$GBS_DATA_DIR` if set, otherwise from `/usr/share/gbs-rs`, then
`/usr/share/gbs`.

## Quick start

```
cd my-package                      # a git repository with packaging/*.spec
gbs-rs build -A armv7l             # build with the default profile
gbs-rs build -A x86_64 -P tizen -B ~/GBS-ROOT-2
```

More in [docs/getting-started.md](docs/getting-started.md) and
[docs/configuration.md](docs/configuration.md).

## Documentation

| Document | Contents |
|---|---|
| [docs/getting-started.md](docs/getting-started.md) | install, first build, common commands, environment variables |
| [docs/configuration.md](docs/configuration.md) | `.gbs.conf` layout and the options gbs-rs adds |
| [docs/rpm-store.md](docs/rpm-store.md) | the shared RPM store: design, behaviour, troubleshooting |
| [docs/packaging.md](docs/packaging.md) | building the .deb packages and publishing a release |
| [docs/development.md](docs/development.md) | tests, coverage, parity harness, code layout |
| [docs/standalone-plan.md](docs/standalone-plan.md) | plan to drop the remaining external tools |

## Intentional differences from the Python gbs

| Area | Python gbs | gbs-rs |
|---|---|---|
| Running depanneur | `os.system(' '.join(cmd))` through a shell, so `$`, `(` and quotes in option values are interpreted | argv passed straight to the process, no shell |
| `gbs -d build` | the sub-command default of `--debug` overrides the global `-d` | the two are ORed |
| Empty `--binary-list` entries | `--binary-list=,foo` | empty entries are dropped |
| gbp output | gbp runs in-process and uses gbs's log format | gbp CLIs run as child processes and print their own `gbp:` prefix |
| `info` / `debug` logs | stdout | stdout (same); `warning` / `error` go to stderr |
| HTTP | pycurl / requests | the `curl` CLI; credentials go over stdin (`--config -`), never argv |
| Downloaded RPMs | cached per build root | shared store, see [docs/rpm-store.md](docs/rpm-store.md) |

Kept on purpose: TLS verification is disabled for repository downloads and
`passwdx` is reversible encoding, as in the original.

## Known gaps

* Line coverage is about 88% (target 80%). Not covered: the container-only
  `/dev` bind-mount branch of `chroot`, the network clone of git-ref-mapping,
  and the kvm happy path. Branch coverage is not measured.
* Not run against a live OBS (`remotebuild`) or QuickBuild (`qbbuild`) server;
  those commands are tested with fake `osc` / `curl` only.
* The shared RPM store is tested with a fake `depanneur`; see
  [docs/rpm-store.md](docs/rpm-store.md#verification-status).

## License

GPL-2.0-only, the same as gbs. See [LICENSE](LICENSE).
