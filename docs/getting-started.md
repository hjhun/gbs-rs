# Getting started

## Build and install

```
git clone <this repository> gbs-rs && cd gbs-rs
cargo build --release
install -m 755 target/release/gbs-rs ~/.local/bin/    # or: cargo install --path .
gbs-rs --version
```

`gbs-rs` can sit next to `gbs`; it does not replace it. Alias it if you want
the old name: `alias gbs=gbs-rs`.

## Host requirements

| Needed by | Tools |
|---|---|
| `build`, `depends` | `depanneur`, obs-build (`/usr/lib/build`), `rpm`, `sudo` |
| `export`, `import`, `changelog`, `devel`, `clone`, `pull` | `git`, plus the gbp rpm tools for the parts not yet done in Rust |
| repository and OBS access | `curl` |
| `createimage` | `mic` |

`depanneur` is found on `PATH`; if `VIRTUAL_ENV` is set, `$VIRTUAL_ENV/usr/bin/depanneur` is used.

## First build

1. Create `~/.gbs.conf` (see [configuration.md](configuration.md)). The built-in
   default points at the public Tizen repositories.
2. In the package's git repository (it must contain `packaging/<name>.spec`):

```
gbs-rs build -A armv7l
```

The result is in `~/GBS-ROOT/local/repos/<profile>/<arch>/RPMS`.

## Useful options

| Option | Meaning |
|---|---|
| `-A, --arch` | target architecture (default: host) |
| `-P, --profile` | profile from `.gbs.conf` |
| `-B, --buildroot` | build root, default `~/GBS-ROOT/`; use several to build in parallel |
| `-R, --repository` | extra rpm-md repository or local directory |
| `--skip-conf-repos` | use only `-R` repositories |
| `-C, --clean` | delete the old build root first |
| `--noinit` | reuse the existing build root, no network |
| `--ccache`, `--threads N` | speed |
| `--spec-check warn|strict|off` | scan spec files for dangerous commands |
| `--include-all` | build uncommitted changes too |

Run `gbs-rs <command> --help` for the full list.

## Building in parallel

Use one build root per concurrent build:

```
gbs-rs build -A x86_64 -B ~/GBS-ROOT-2 &
gbs-rs build -A armv7l -B ~/GBS-ROOT-3 &
```

With the [shared RPM store](rpm-store.md) the roots no longer download the same
packages separately.

## Environment variables

| Variable | Effect |
|---|---|
| `TIZEN_BUILD_ROOT` | build root when `-B` is not given |
| `GBS_DATA_DIR` | directory holding `mapping.conf`; default search: `/usr/share/gbs-rs`, then `/usr/share/gbs` |
| `GBS_GBP` | `external` forces the gbp tools for export, changelog and `.src.rpm` import |
| `GBS_DEPANNEUR` | `external` forces the Perl `depanneur` for `gbs depends` and `gbs build` (both run in process by default and fall back to Perl for unsupported options) |
| `GBS_INIT_SKIP` | `0` always runs the build-root initialization of `gbs build` |
| `GBS_RPMLIST` | `0` leaves dependency expansion to `init_buildsystem` |
| `GBS_PREFETCH_JOBS` | parallel downloads of the packages a build root needs (default 8); each file is checked with `rpm -K` and `--rpmlist` names the cached files, so `init_buildsystem` downloads nothing. `0`, or a failed download, leaves the whole package list to `init_buildsystem` |
| `GBS_SCHEDULE` | `depanneur` starts ready packages in depanneur's order; by default the package that the longest chain of other builds waits on starts first |
| `GBS_WORKTREE_JOBS` | `--worktree` targets built at the same time (default 1); each target logs to `<build root>/gbs-rs-build.log` |
| `GBS_SSL_VERIFY` | `1` verifies TLS certificates of downloads (same as `[general] ssl_verify = yes`) |
| `GBS_MANIFEST_URL` | manifest repository for `--full-build` / `--deps-build` |
| `VIRTUAL_ENV` | prefix containing `usr/bin/depanneur` |
| `HOME` | must be absolute; `~` in config paths expands to it |

## Troubleshooting

* *No package repository specified* - the profile has no `repos`, or the
  profile name is wrong; check `-P` and `[general] profile`.
* *rpm store ... skipped* - only a warning; see [rpm-store.md](rpm-store.md).
* Use `-d` for debug output. Repository credentials are never printed.
