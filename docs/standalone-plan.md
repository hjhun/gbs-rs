# Making gbs-rs self-contained

Goal: remove the non-C external tools gbs-rs calls. C programs (`git`,
`curl`, `rpm`, `cpio`, ...) stay.

| Tool | Used by | Language / size | Replacement | Status |
|---|---|---|---|---|
| `osc` | remotebuild | Python, 22k lines (only `osc api` is used) | OBS REST calls over `curl` (`cmd/obs.rs`, `ObsHttp`) | done, only tested with a fake curl |
| `repo` | build --full-build / --deps-build | Python | manifest parsing + parallel `git fetch` (`cmd/build/manifest.rs`); URL from `GBS_MANIFEST_URL` | done, tested with local git repos only |
| gbp rpm tools (`git-buildpackage-rpm`, `git-import-srpm`, `git-import-orig-rpm`, `gbp-pq-rpm`, `git-rpm-ch`, `gbp-clone`, `gbp-pull`) | export, import, devel, changelog, clone, pull | Python, 11k lines for all of gbp | in-process Rust, one tool at a time, export first (`native_export.rs`) | export: native and plain upstream-branch packages done in-process, byte-identical to gbp on 8 real repos and a patch test repo. Still gbp: squash/orphan packaging, merge commits, non-ASCII or gbp-rpm: commits, existing Patch tags, pristine-tar, submodules, work-tree export. changelog (`rpm_ch.rs`) and `.src.rpm` import with spec patch import (`rpm_import.rs`, `rpm_patches.rs`) are in-process too, checked against gbp; `git-import-orig-rpm`, devel, clone, pull still call gbp (decision: `git-import-orig-rpm` stays on gbp). `GBS_GBP=external` forces gbp. |
| `depanneur` | build, depends | Perl, 3.4k lines | Rust module `src/depanneur/` | `gbs depends` done in-process (spec parser, dist conf, repomd and rpm-dir readers, dependency expansion, depsort, XML), checked against the Perl tool on real specs, repos and rpm dirs. `gbs build` also has an in-process port (collection/export cache, scheduler, runner, repo update, reports), checked against the Perl tool with a fake `sudo`; it is the default; `GBS_DEPANNEUR=external` forces Perl. Real root builds on x86_64 (one package, and four packages with `--threads 2` including a failing one) give the same rpm contents, repository tree and report as Perl. Build-root initialization is skipped when its inputs are unchanged (`initskip.rs`) and dependency expansion is native (`expanddeps.rs`, byte-identical to `expanddeps` on 370 sample specs) and passed with `--rpmlist`; measured on one package: `%prep` starts after 9 s with Perl init, 5-6 s with the native list, 0 s when initialization is skipped. Still Perl: `--style` other than git, repositories from `local.yaml`, `--preordered-list`/`--profiling`, `--dryrun`, personality wrappers, unknown options. `GBS_DEPANNEUR=external` forces Perl. |
| `build` (OBS build scripts) | chroot builds | Bash/Perl, 18k lines under /usr/lib/build | Rust module | decision: stays external (no performance gain from a port; `order` remains Perl inside `init_buildsystem`) |
| `mic` | createimage | Python, 55k lines | Rust module | planned, last |

Each step keeps the old external call available until the Rust version gives
identical results on the parity harness (`tests/parity/run.py`) and, where a
build is involved, identical RPMs for a real package.
