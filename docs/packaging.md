# Packaging and releases

## What the package contains

| Path | Contents |
|---|---|
| `/usr/bin/gbs-rs` | stripped release binary |
| `/usr/share/gbs-rs/` | `mapping.conf`, `trigger-qb-config-template.xml` (copies of the gbs data files) |
| `/usr/share/doc/gbs-rs/` | README, guides, copyright, changelog |
| `/usr/share/man/man1/gbs-rs.1.gz` | short man page |

The kvm kernel and initrd (`vmlinuz`, `initrd`) are not shipped; they stay
in `/usr/share/gbs` from the `gbs` package (`Suggests: gbs`).

Dependencies: `libc6 (>= <floor>)` where the floor is computed from the binary
(2.39 today, so Ubuntu 24.04 or newer), `libgcc-s1`, `sudo`, `git`, `curl`, and
the Tizen tools `depanneur`, `git-buildpackage-rpm`, `librpm-tizen`. `mic` is
recommended. There is no `Conflicts` with `gbs`.

## Build locally

Needs `dpkg-deb` and a Rust toolchain. Version format is `X.Y.Z-N`, where
`X.Y.Z` must equal the version in `Cargo.toml`.

```
# amd64
packaging/deb/build-deb.sh x86_64-unknown-linux-gnu amd64 2.1.1-1

# arm64 (cross): gcc-aarch64-linux-gnu, binutils-aarch64-linux-gnu,
# and: rustup target add aarch64-unknown-linux-gnu
OBJDUMP=aarch64-linux-gnu-objdump \
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  packaging/deb/build-deb.sh aarch64-unknown-linux-gnu arm64 2.1.1-1
```

Output: `dist/gbs-rs_<version>_<arch>.deb`. Timestamps use
`SOURCE_DATE_EPOCH` (default: last commit time).

Check a package without installing it:

```
dpkg-deb -I dist/gbs-rs_2.1.1-1_amd64.deb
lintian dist/gbs-rs_2.1.1-1_amd64.deb
dpkg-deb -x dist/gbs-rs_2.1.1-1_amd64.deb /tmp/x && /tmp/x/usr/bin/gbs-rs --version
# arm64 binary on an amd64 host: qemu-aarch64 -L /usr/aarch64-linux-gnu /tmp/y/usr/bin/gbs-rs --version
```

`lintian` reports one warning, `initial-upload-closes-no-bugs`, which does not
apply outside Debian.

## Release

1. Update `version` in `Cargo.toml` (and `Cargo.lock`) and merge to `main`.
2. Tag and push: `git tag v2.1.1 && git push origin v2.1.1`. A tag `vX.Y.Z` builds
   `X.Y.Z-1`; a tag `vX.Y.Z-N` builds revision `N` of the same upstream version
   (packaging-only fixes).
3. `.github/workflows/release.yml` runs fmt, clippy and tests, builds amd64 and
   arm64 packages, runs lintian and a smoke test, and creates the GitHub Release
   with both `.deb` files and `SHA256SUMS`.
4. Its `apt` job adds both packages to the signed apt repository on the
   `gh-pages` branch (served at https://hjhun.github.io/gbs-rs) with
   `packaging/apt/update-repo.sh`. Older versions stay in `pool/`.

## apt repository

* Signing key: ed25519, sign only, no expiry, fingerprint
  `92C5312F274ECD04F5A07AEB2D0CA91EEC4E2FF6`. The private key exists only
  as the Actions secret `APT_SIGNING_KEY`; the public key is `gbs-rs.gpg`
  (binary, for `signed-by`) and `gbs-rs.asc` at the repository root.
* To rotate it, create a new key, replace the secret, re-run
  `update-repo.sh` on the `gh-pages` checkout and tell users to fetch
  `gbs-rs.gpg` again.
* Local check without root:
  `update-repo.sh site dist/*.deb` with a throwaway `GNUPGHOME`, then
  `apt-get -o Dir::Etc::sourcelist=... -o Dir::State=... update` against
  `file://$PWD/site`.

`.github/workflows/ci.yml` runs fmt, clippy and tests on every push and pull request.
Third-party actions are pinned to commit SHAs.

## Known limits

* Packages are built on Ubuntu 24.04, so they need glibc 2.39 or newer.
* The arm64 binary is checked by running `--version` under qemu only; it has not
  been installed on a real arm64 device, and `apt install` has not been run
  against the Tizen tools repository.
