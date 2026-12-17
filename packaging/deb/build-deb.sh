#!/usr/bin/env bash
# Builds gbs-rs_<version>_<arch>.deb.
#
# usage: packaging/deb/build-deb.sh <rust-target> <deb-arch> <deb-version> [out-dir]
#   e.g. packaging/deb/build-deb.sh x86_64-unknown-linux-gnu amd64 2.1.1-1
#
# For a cross target set CARGO_TARGET_<TRIPLE>_LINKER and OBJDUMP (see
# docs/packaging.md). <deb-version> is X.Y.Z-N; X.Y.Z must equal Cargo.toml.
set -euo pipefail

target=${1:?rust target}
arch=${2:?deb architecture}
version=${3:?deb version X.Y.Z-N}
out=${4:-dist}
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

crate=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
if [[ "${version%-*}" != "$crate" || "$version" != *-* ]]; then
  echo "deb version $version does not match Cargo.toml version $crate-N" >&2
  exit 1
fi

cargo build --release --locked --target "$target"
bin="target/$target/release/gbs-rs"

# Lowest glibc the binary needs.
glibc=$("${OBJDUMP:-objdump}" -T "$bin" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//' | sort -V | tail -1)
libc="libc6 (>= ${glibc:-2.34})"

epoch=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

chmod 755 "$stage"
install -d -m 755 "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/share/gbs-rs" \
  "$stage/usr/share/doc/gbs-rs" "$stage/usr/share/man/man1"
install -m 755 "$bin" "$stage/usr/bin/gbs-rs"
install -m 644 packaging/data/* "$stage/usr/share/gbs-rs/"
gzip -9n -c packaging/man/gbs-rs.1 > "$stage/usr/share/man/man1/gbs-rs.1.gz"
chmod 644 "$stage/usr/share/man/man1/gbs-rs.1.gz"
install -m 644 README.md docs/*.md "$stage/usr/share/doc/gbs-rs/"
install -m 644 packaging/deb/copyright "$stage/usr/share/doc/gbs-rs/copyright"
{
  echo "gbs-rs ($version) unstable; urgency=medium"
  echo
  echo "  * Release $version."
  echo
  echo " -- Hwankyu Jhun <36876573+hjhun@users.noreply.github.com>  $(date -u -d "@$epoch" '+%a, %d %b %Y %H:%M:%S +0000')"
} | gzip -9n > "$stage/usr/share/doc/gbs-rs/changelog.Debian.gz"
chmod 644 "$stage/usr/share/doc/gbs-rs/changelog.Debian.gz"

size=$(du -sk --exclude=DEBIAN "$stage" | cut -f1)
sed -e "s|@VERSION@|$version|" -e "s|@ARCH@|$arch|" -e "s|@SIZE@|$size|" \
  -e "s|@LIBC@|$libc|" packaging/deb/control.in > "$stage/DEBIAN/control"
(cd "$stage" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)

find "$stage" -exec touch -h -d "@$epoch" {} +
mkdir -p "$out"
deb="$out/gbs-rs_${version}_$arch.deb"
dpkg-deb --root-owner-group -Zxz --build "$stage" "$deb" >/dev/null
echo "$deb"
