# Making gbs-rs self-contained

Goal: remove the non-C external tools gbs-rs calls. C programs (`git`,
`curl`, `rpm`, `cpio`, ...) stay.

| Tool | Used by | Language / size | Replacement | Status |
|---|---|---|---|---|
| `osc` | remotebuild | Python, 22k lines (only `osc api` is used) | OBS REST calls over `curl` (`cmd/obs.rs`, `ObsHttp`) | done, only tested with a fake curl |
| `repo` | build --full-build / --deps-build | Python | manifest parsing + parallel `git fetch` (`cmd/build/manifest.rs`); URL from `GBS_MANIFEST_URL` | done, tested with local git repos only |
| gbp rpm tools (`git-buildpackage-rpm`, `git-import-srpm`, `git-import-orig-rpm`, `gbp-pq-rpm`, `git-rpm-ch`, `gbp-clone`, `gbp-pull`) | export, import, devel, changelog, clone, pull | Python, 11k lines for all of gbp | in-process Rust, one tool at a time, export first (`native_export.rs`) | export: native and plain upstream-branch packages done in-process, byte-identical to gbp on 8 real repos and a patch test repo. Still gbp: squash/orphan packaging, merge commits, non-ASCII or gbp-rpm: commits, existing Patch tags, pristine-tar, submodules, work-tree export. import, devel, changelog, clone, pull still call gbp. `GBS_GBP=external` forces gbp. |
| `depanneur` | build, depends | Perl, 3.4k lines | Rust module `src/depanneur/` | `gbs depends` done in-process (spec parser, dist conf, repomd and rpm-dir readers, dependency expansion, depsort, XML), checked against the Perl tool on real specs, repos and rpm dirs. `gbs build` also has an in-process port (collection/export cache, scheduler, runner, repo update, reports), checked against the Perl tool with a fake `sudo`; it is the default; `GBS_DEPANNEUR=external` forces Perl. Real root builds on x86_64 (one package, and four packages with `--threads 2` including a failing one) give the same rpm contents, repository tree and report as Perl. Still Perl: `--style` other than git, repositories from `local.yaml`, `--preordered-list`/`--profiling`, `--dryrun`, personality wrappers, unknown options. `GBS_DEPANNEUR=external` forces Perl. |
| `build` (OBS build scripts) | chroot builds | Bash/Perl, 18k lines under /usr/lib/build | Rust module | planned, largest risk |
| `mic` | createimage | Python, 55k lines | Rust module | planned, last |

Each step keeps the old external call available until the Rust version gives
identical results on the parity harness (`tests/parity/run.py`) and, where a
build is involved, identical RPMs for a real package.
