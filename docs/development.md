# Development

## Layout

| Path | Contents |
|---|---|
| `src/cli.rs`, `src/cli/` | clap command line definitions |
| `src/cmd/` | one module per sub-command (`build`, `export`, `submit`, ...) |
| `src/conf.rs`, `src/conf/` | layered `.gbs.conf` handling |
| `src/rpm_store.rs` | shared RPM store |
| `src/native_export.rs`, `src/upstream_export.rs`, `src/patchgen.rs` | in-process export |
| `src/http.rs`, `src/proc.rs`, `src/git.rs` | wrappers around `curl`, child processes and `git` |
| `tests/cli.rs` | end-to-end tests with fake external tools on `PATH` |
| `tests/parity/run.py` | comparison with the Python gbs |

The crate is `#![forbid(unsafe_code)]`. External programs are always started
with an argument vector (`proc::run`), never through a shell.

## Tests

```
cargo test                                  # unit, doc and end-to-end tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo llvm-cov --summary-only               # line coverage, target >= 80%
```

End-to-end tests run the real binary with a temporary `HOME` and fake
`depanneur`, `curl`, `osc` and gbp tools that record their arguments in
`$REC`. Add a test there for every new option or failure path.

## Parity with Python gbs

```
python3 tests/parity/run.py --legacy <gbs source tree> --rust target/release/gbs-rs --work <dir>
```

Runs both implementations in a bubblewrap sandbox and compares depanneur and
gbp arguments, `speccheck` output, config rewriting and exported source trees.

## Contributing

* Bug fix: write a test that fails because of the bug first, then fix it.
* Keep failure paths clean: no partial files, no changed state on error.
* Do not hold locks during slow I/O.
* Run fmt, clippy and the tests before sending a change.
