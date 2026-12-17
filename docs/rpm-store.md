# Shared RPM store

## Problem

`gbs build` runs `depanneur`, which runs obs-build's `init_buildsystem`. That
script downloads every binary RPM it needs and keeps it in the build root:

```
<build root>/local/cache/<md5 of repo URL>/<name>-<version>-<release>.<arch>.rpm
```

The files are reused on the next build of the **same** root when the repository
still lists the same package id. Each build root has its own cache, so with
`~/GBS-ROOT`, `~/GBS-ROOT-2`, ... the same few hundred packages are downloaded
again for every root. In one measured case 352 packages took about 100 seconds
of a 218 second build although another root already held 351 of them.

## Solution

`gbs-rs build` keeps one store, by default `~/GBS-RPM`, with the same layout:

```
~/GBS-RPM/<md5 of repo URL>/<name>-<version>-<release>.<arch>.rpm
```

It prepares each root's cache around the depanneur run. obs-build and depanneur
are **not modified**.

```
 gbs-rs build -B ~/GBS-ROOT-2
   |
   |  1. lock ~/GBS-RPM/.lock
   |  2. absorb   real *.rpm files in <root>/local/cache/*/  ->  store, leave a symlink
   |  3. link     every stored RPM missing from the cache     ->  symlink into the cache
   |  4. unlock
   v
 depanneur / init_buildsystem      reuses a link if the package id matches,
   |                                otherwise removes it and downloads the new version
   v
   |  5. lock
   |  6. absorb   new downloads (also after a failed build)
   |  7. prune    keep the 2 newest versions per (name, arch); never touch files < 24 h old
   |  8. unlock
```

The lock is held only for local file operations, never during a download or
build, so parallel builds do not wait on each other for long.

### Rules

* **A package is downloaded only when it is not in the store.** A new version has
  a new file name, so it is downloaded and added.
* **Same name, different content.** If the repository rebuilt a package under the
  same file name, obs-build detects the changed package id, removes the link and
  downloads it. The new file replaces the store copy.
* **Old versions.** After each build only the 2 newest versions of every
  package name and architecture stay (ordered with RPM's version comparison).
  Files modified in the last 24 hours are kept, because another build root may
  be using them right now.
* **`repodata/` is not shared.** `createrepomddeps` rewrites it in place, so each
  root keeps its own.
* **Existing caches migrate by themselves.** The first build with `gbs-rs` in a
  root moves its cached RPMs into the store and leaves links behind. Duplicates
  across roots collapse into one file.
* **Never fatal.** If the store cannot be used (bad path, permissions, full
  disk) `gbs-rs` prints `info: rpm store ... skipped: <reason>` (not a `warning:` line, so log audits stay clean) and
  builds as before.

### Why symlinks

Files downloaded by a root-owned build are owned by root inside user-owned
directories. A user cannot hardlink them when `fs.protected_hardlinks=1` (the
usual default), but can rename them, and obs-build already follows symlinks in
this directory. If the store is on another file system the file is copied to a
temporary name and renamed into place.

## Configuration

In `~/.gbs.conf`:

```ini
[general]
rpm_cache = ~/GBS-RPM      # default
# rpm_cache =              # empty: disable, behave like gbs
# rpm_cache = /data/gbs-rpm
```

The number of kept versions (2) and the grace period (24 h) are constants in
`src/rpm_store.rs` (`KEEP_VERSIONS`, `PRUNE_GRACE`).

Each build prints one line before and after depanneur:

```
info: rpm store before build: absorbed 0, linked 351, pruned 0
info: rpm store after build: absorbed 4, linked 0, pruned 12
```

## Operations

| Task | How |
|---|---|
| See size and old versions | `gbs-rs rpm-store status` |
| Move existing per-root caches into the store | `gbs-rs rpm-store migrate --dry-run`, then `gbs-rs rpm-store migrate [ROOT...]` (default roots: `~/GBS-ROOT` and `~/GBS-ROOT-*`). Only moves files and leaves links; nothing is downloaded. |
| Remove old versions now | `gbs-rs rpm-store prune [--keep N] [--grace-hours H]` (defaults 2 and 24) |
| Start from scratch | delete `~/GBS-RPM`; roots keep dangling links that the next build removes |
| Stop using it | set `rpm_cache =`; links in old roots keep working while the store exists |
| Move it | change `rpm_cache`; copy the directory first to avoid re-downloading |

## Troubleshooting

* **Everything is downloaded again.** The repository URL changed (the directory
  name is the md5 of the URL, including a trailing slash), or the store was
  deleted. Different snapshot URLs are different repositories.
* **`rpm store before build skipped: ...`.** Check that the directory is writable
  by your user and that `HOME` is absolute.
* **Build reports a missing RPM.** A link points to a file that was pruned by
  another user. Run the build again; dangling links are removed first. Do not
  share one store between different users.
* **Disk usage grew.** Each (name, arch) keeps 2 versions per repository, and
  files younger than 24 h are never pruned.

## Verification status

* Unit tests: file name parsing, RPM version ordering (`~`, `^`, zero padding),
  absorb of read-only files, link seeding, dangling links, pruning with grace
  period, missing directories, unusable store path.
* End-to-end tests with a fake `depanneur`: a download in one root is reused in
  another, downloads of a failed build are kept, the store can be disabled, and
  a bad store path does not fail the build.
* **Not yet measured:** download time with a real `depanneur` build. Treat the
  expected speed-up as a hypothesis until you compare two real builds with
  `grep -c 'downloading http' <build log>`.
