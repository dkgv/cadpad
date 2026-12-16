#!/bin/bash
# C1/C4 audit: verify the pure-Rust candidate path builds, tests and runs
# without OCCT. Every command runs in a fresh target directory, with OCCT
# environment variables unset and with a local target/occt install hidden from
# the process tree. Built executables and dylibs are scanned for OCCT/TK links.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

created_target=0
if [[ -n "${CADPAD_NO_OCCT_TARGET_DIR:-}" ]]; then
    target_dir="$CADPAD_NO_OCCT_TARGET_DIR"
    mkdir -p "$target_dir"
else
    target_dir="$(mktemp -d "${TMPDIR:-/tmp}/cadpad-isolated-target.XXXXXX")"
    created_target=1
fi
cleanup() {
    if [[ "$created_target" == 1 && "${CADPAD_NO_OCCT_KEEP_TARGET:-0}" != 1 ]]; then
        rm -rf "$target_dir"
    fi
}
trap cleanup EXIT

occt_hidden="$root/target/occt"
hide_profile=""
use_sandbox=0
if [[ -d "$occt_hidden" ]]; then
    if ! command -v sandbox-exec >/dev/null 2>&1; then
        fail "target/occt exists but sandbox-exec is unavailable; cannot hide OCCT from the audit"
    fi
    use_sandbox=1
    hide_profile="$(mktemp "${TMPDIR:-/tmp}/cadpad-no-occt.XXXXXX")"
    printf '(version 1)\n(allow default)\n(deny file-read* (subpath "%s"))\n' "$occt_hidden" > "$hide_profile"
fi
cleanup_all() {
    if [[ -n "$hide_profile" ]]; then
        rm -f "$hide_profile"
    fi
    cleanup
}
trap cleanup_all EXIT

occt_env_vars=(
    OCCT_INCLUDE_DIR
    OCCT_LIB_DIR
    OCCT_BUILD_ROOT
    OCCT_ROOT
    OCCT_DIR
    OCCT_HOME
    OpenCASCADE_DIR
    CASROOT
    DYLD_LIBRARY_PATH
    DYLD_FALLBACK_LIBRARY_PATH
    LD_LIBRARY_PATH
)
env_args=()
for var in "${occt_env_vars[@]}"; do
    env_args+=(-u "$var")
done

run_env() {
    if [[ "$use_sandbox" == 1 ]]; then
        env "${env_args[@]}" CARGO_TARGET_DIR="$target_dir" \
            sandbox-exec -f "$hide_profile" "$@"
    else
        env "${env_args[@]}" CARGO_TARGET_DIR="$target_dir" "$@"
    fi
}

echo "== C1/C4 no-OCCT audit =="
echo "repo: $root"
echo "target: $target_dir"
if [[ "$use_sandbox" == 1 ]]; then
    echo "occt hiding: sandbox-exec denies reads of $occt_hidden"
    if run_env test -e "$occt_hidden/install/lib"; then
        fail "could not hide $occt_hidden from audit commands"
    fi
else
    echo "occt hiding: no repo target/occt directory present"
fi
echo "occt env: ${occt_env_vars[*]} unset"
echo

echo "-- dependency trees --"
check_tree() {
    local pkg="$1"
    local tree
    tree="$(run_env cargo tree --locked -p "$pkg" -e normal,build,dev --prefix none)"
    printf '%s\n' "$tree"
    printf '%s\n' "$tree" | grep -Eq "^${pkg} v" || fail "$pkg is missing from cargo tree"
    if printf '%s\n' "$tree" | grep -Eiq 'occt|opencascade|cadpad-native-kernel|libTK[A-Z]'; then
        fail "$pkg dependency graph contains OCCT/native-kernel"
    fi
    echo "OK: $pkg has no OCCT or cadpad-native-kernel dependency"
}
check_tree cadpad-kernel
echo
check_tree cadpad-candidate-worker
echo

echo "-- build candidate crates --"
run_env cargo build --locked -p cadpad-kernel -p cadpad-candidate-worker --bins --tests
echo

echo "-- test candidate crates --"
test_log="$(mktemp "${TMPDIR:-/tmp}/cadpad-no-occt-test.XXXXXX")"
run_env cargo test --locked -p cadpad-kernel -p cadpad-candidate-worker -- --test-threads=1 | tee "$test_log"
result_lines="$(grep -c '^test result: ok\.' "$test_log" || true)"
passed="$(awk '/^test result: ok\./ { for (i = 1; i <= NF; i++) if ($i == "passed;") sum += $(i - 1) } END { print sum + 0 }' "$test_log")"
if grep -q '^test result: FAILED' "$test_log"; then
    fail "candidate crate tests failed"
fi
[[ "$result_lines" -gt 0 ]] || fail "candidate crate tests produced no test result lines"
[[ "$passed" -gt 0 ]] || fail "candidate crate tests executed zero passing tests"
echo "OK: candidate crate tests executed $passed passing tests across $result_lines binaries"
rm -f "$test_log"
echo

echo "-- build candidate worker --"
run_env cargo build --locked -p cadpad-candidate-worker --bin cadpad-native-worker-candidate
worker="$target_dir/debug/cadpad-native-worker-candidate"
[[ -x "$worker" ]] || fail "candidate worker binary missing at $worker"
echo "candidate worker: $worker"
echo

echo "-- candidate_slice with forced candidate --"
slice_log="$(mktemp "${TMPDIR:-/tmp}/cadpad-no-occt-slice.XXXXXX")"
run_env env CADPAD_FORCE_CANDIDATE=1 CADPAD_CANDIDATE_WORKER="$worker" \
    cargo test --locked -p cadpad-core --test candidate_slice -- --nocapture --test-threads=1 | tee "$slice_log"
if grep -q 'skipping: build cadpad-candidate-worker first' "$slice_log"; then
    fail "candidate_slice skipped because the candidate worker was missing"
fi
grep -q 'test forced_candidate_worker_builds_inspects_edits_exports_and_rebuilds \.\.\. ok' "$slice_log" \
    || fail "candidate_slice test did not pass"
grep -Eq '^test result: ok\. 1 passed; 0 failed' "$slice_log" \
    || fail "candidate_slice did not execute exactly one passing test"
echo "OK: candidate_slice executed 1 passing test with forced candidate worker"
rm -f "$slice_log"
echo

echo "-- scan built binaries and dylibs for OCCT/TK links --"
scan_list="$(mktemp "${TMPDIR:-/tmp}/cadpad-no-occt-scan.XXXXXX")"
find "$target_dir/debug" -type f \
    \( -perm -u+x -o -name '*.dylib' -o -name '*.so' \) -print > "$scan_list"
grep -qx "$worker" "$scan_list" || fail "candidate worker not in scan list"
grep -Eq '/candidate_slice-[^/]+$' "$scan_list" || fail "candidate_slice test binary not in scan list"

scan_tool=""
if command -v otool >/dev/null 2>&1; then
    scan_tool="otool -L"
elif command -v ldd >/dev/null 2>&1; then
    scan_tool="ldd"
else
    fail "neither otool nor ldd is available for dynamic-link scanning"
fi

scanned=0
scanned_binaries=0
while IFS= read -r file; do
    if [[ "$scan_tool" == "otool -L" ]]; then
        deps="$(otool -L "$file" 2>/dev/null | sed "1d" || true)"
    else
        deps="$(ldd "$file" 2>/dev/null || true)"
    fi
    [[ -n "$deps" ]] || continue
    scanned=$((scanned + 1))
    if printf '%s\n' "$deps" | grep -Eiq 'occt|opencascade|libTK[A-Z]'; then
        echo "OCCT/TK link found in $file:" >&2
        printf '%s\n' "$deps" | grep -Ei 'occt|opencascade|libTK[A-Z]' >&2
        exit 1
    fi
    scanned_binaries=$((scanned_binaries + 1))
done < "$scan_list"
rm -f "$scan_list"

[[ "$scanned" -gt 0 ]] || fail "no built binaries or dylibs were scanned"
echo "OK: scanned $scanned binaries/dylibs with $scan_tool; no OCCT/TK libraries linked"
echo
echo "PASS: candidate path builds, tests and runs without OCCT"
