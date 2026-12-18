#!/bin/bash
# Real build-root check of the in-process depanneur against the Perl one.
#
# usage: tests/real_root/matrix.sh PACKAGE_DIR OUT_DIR [ARCH...]
#
# For each architecture (default: x86_64 armv7l) it builds PACKAGE_DIR with
#   perl     GBS_DEPANNEUR=external, fresh root      (reference)
#   native   in process, fresh root                 (full init + prefetch)
#   rebuild  in process, same root again            (init skip expected)
#   noinit   in process, --noinit
#   incr     in process, --incremental (skips %prep like Perl gbs, so a
#            package that generates sources in %prep fails here too)
# and compares the RPMs of "perl" and "native" (names, file lists, requires,
# provides). Repositories, profile and build conf come from gbs.conf as for
# any build; pass -P etc. through GBS_RS_ARGS. Needs sudo (asked once).
#
# Environment: GBS_RS (default: gbs-rs), GBS_RS_ARGS (extra build options).
set -u

pkg=${1:?package directory}
out=${2:?output directory}
shift 2
archs=("$@")
[ ${#archs[@]} -eq 0 ] && archs=(x86_64 armv7l)
gbs=${GBS_RS:-gbs-rs}
read -r -a extra <<< "${GBS_RS_ARGS:-}"

pkg=$(cd "$pkg" && pwd) || exit 2
mkdir -p "$out" && out=$(cd "$out" && pwd) || exit 2
summary="$out/summary.txt"
: > "$summary"

sudo -v || exit 2

note() { printf '%-8s %-8s %s\n' "$1" "$2" "$3" | tee -a "$summary"; }

# run NAME ARCH ROOT [ENV=VALUE...] -- [BUILD OPTIONS...]
run() {
    local name=$1 arch=$2 root=$3
    shift 3
    local envs=()
    while [ $# -gt 0 ] && [ "$1" != -- ]; do envs+=("$1"); shift; done
    shift
    local log="$out/$arch-$name.log" start end rc
    start=$(date +%s)
    (cd "$pkg" && env "${envs[@]}" "$gbs" build -A "$arch" -B "$root" "${extra[@]}" "$@") > "$log" 2>&1
    rc=$?
    end=$(date +%s)
    printf '%-8s %-8s exit=%-3s %4ss  %s\n' "$arch" "$name" "$rc" "$((end - start))" "$log" | tee -a "$summary"
}

# rpm_facts ROOT ARCH: one line per fact of every binary rpm built in ROOT
rpm_facts() {
    local f
    find "$1/local/repos" -path "*/$2/RPMS/*.rpm" 2>/dev/null | sort | while read -r f; do
        local n
        n=$(rpm -qp --qf '%{NAME}' "$f" 2>/dev/null)
        rpm -qlp "$f" 2>/dev/null | sed "s|^|$n file |"
        rpm -qp --requires "$f" 2>/dev/null | sed "s|^|$n requires |"
        rpm -qp --provides "$f" 2>/dev/null | sed "s|^|$n provides |"
    done
}

for arch in "${archs[@]}"; do
    perl_root="$out/root-perl-$arch"
    native_root="$out/root-native-$arch"
    run perl "$arch" "$perl_root" GBS_DEPANNEUR=external --
    run native "$arch" "$native_root" --
    run rebuild "$arch" "$native_root" -- --overwrite
    grep -q 'init skipped' "$out/$arch-rebuild.log" ||
        note "$arch" rebuild "no 'init skipped' in the timing summary"
    rpm_facts "$perl_root" "$arch" > "$out/$arch-perl.facts"
    rpm_facts "$native_root" "$arch" > "$out/$arch-native.facts"
    if [ ! -s "$out/$arch-perl.facts" ]; then
        note "$arch" compare "SKIP: the perl build made no rpms"
    elif diff -u "$out/$arch-perl.facts" "$out/$arch-native.facts" > "$out/$arch-rpm.diff"; then
        note "$arch" compare "same rpm contents ($(wc -l < "$out/$arch-perl.facts") facts)"
    else
        note "$arch" compare "DIFFERENT: $out/$arch-rpm.diff"
    fi
    run noinit "$arch" "$native_root" -- --noinit --overwrite
    run incr "$arch" "$native_root" -- --incremental
done
echo "summary: $summary"
