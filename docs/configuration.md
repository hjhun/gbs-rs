# Configuration

`gbs-rs` reads the same files as gbs and merges them, first match wins:

1. the file given with `-c`, or `.gbs.conf` in the current directory (and in the
   directory being built, when it differs)
2. `~/.gbs.conf`
3. `/etc/gbs.conf`
4. built-in defaults

The format is INI. A commented example is in
[`src/conf/default.conf`](../src/conf/default.conf).

## `[general]`

| Key | Default | Meaning |
|---|---|---|
| `profile` | - | active profile section, e.g. `profile.tizen` |
| `tmpdir` | `/var/tmp` | scratch space |
| `buildroot` | `~/GBS-ROOT/` | build root; `${tmpdir}` and `${profile}` expand |
| `packaging_dir` | `packaging` | directory with the spec file |
| `packaging_branch` | `master` | branch holding packaging (orphan layout) |
| `upstream_branch`, `upstream_tag` | `upstream`, `upstream/${upstreamversion}` | upstream source |
| `squash_patches_until` | empty | commit up to which patches are squashed |
| `fallback_to_native` | empty | retry export as a native package on failure |
| `editor` | empty | editor for interactive commands |
| **`rpm_cache`** | `~/GBS-RPM` | **gbs-rs only.** Shared RPM store; empty disables it. See [rpm-store.md](rpm-store.md) |
| **`ssl_verify`** | (off) | **gbs-rs only.** `yes` verifies TLS certificates of repository and package downloads; off matches gbs (`curl --insecure`) |

## Profiles and repositories

```ini
[general]
profile = profile.tizen

[profile.tizen]
repos = repo.base, repo.unified
buildconf = ~/tizen-build.conf      # optional
exclude_packages = libtool          # optional

[repo.base]
url = https://download.tizen.org/snapshots/TIZEN/Tizen/Tizen-Base/reference/repos/standard/packages/

[repo.unified]
url = https://download.tizen.org/snapshots/TIZEN/Tizen/Tizen-Unified/reference/repos/standard/packages/

[repo.mine]
url = /absolute/path/to/local/repo   # local repos must be absolute
```

`user` and `passwd` can be set per repository, per profile or in `[general]`.
`passwd` entries are rewritten to `passwdx` (bz2 + base64). That is reversible
encoding, not encryption; keep `.gbs.conf` private (`chmod 600`).

## Other sections

* `[obs]` and `[remotebuild]` - OBS server, user and base project for
  `remotebuild` and `submit`.
* `[quickbuild]` - `url`, `conf_path`, credentials and build variables for `qbbuild`.
* `[orphan-devel]` (packaging branch of the orphan layout) and `[build]`
  (legacy repository keys) - kept for compatibility.

## Precedence of the build root

`-B` > `TIZEN_BUILD_ROOT` > `buildroot` in the profile > `[general] buildroot`.
