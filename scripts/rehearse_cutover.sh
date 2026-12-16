#!/bin/bash
# C2 cutover rehearsal: exercise the V5 legacy fixture workflows while OCCT is
# absent, on copies of the checked-in fixtures, and rehearse restoring the
# untouched source copies. Exits nonzero on any test failure, skipped guard that
# matters, or byte difference in the frozen fixtures.
#
# Geometry that needs a worker runs with CADPAD_FORCE_CANDIDATE=1 and the
# isolated pure-Rust candidate worker. OCCT environment variables are unset and
# a local target/occt install is denied to the whole process tree with
# sandbox-exec when present on macOS.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

fixtures_src="$root/fixtures/procedural/legacy"
[[ -d "$fixtures_src" ]] || fail "missing V5 legacy fixtures at $fixtures_src"

if command -v shasum >/dev/null 2>&1; then
    hash_file() { shasum -a 256 "$1" | awk '{print $1}'; }
else
    hash_file() { sha256sum "$1" | awk '{print $1}'; }
fi

snapshot_tree() {
    local dir="$1"
    local out="$2"
    : > "$out"
    (
        cd "$dir"
        find . -type f | LC_ALL=C sort | while IFS= read -r file; do
            printf '%s  %s\n' "$(hash_file "$file")" "${file#./}"
        done
    ) > "$out"
}

compare_snapshots() {
    local expected="$1"
    local actual="$2"
    local what="$3"
    local files
    files="$(wc -l < "$expected" | tr -d ' ')"
    if ! diff -u "$expected" "$actual" > "$work/snapshot-diff.txt"; then
        echo "FAIL: $what differs from the frozen snapshot" >&2
        cat "$work/snapshot-diff.txt" >&2
        exit 1
    fi
    echo "OK: $what match the frozen snapshot ($files files)"
}

work="$(mktemp -d "${TMPDIR:-/tmp}/cadpad-c2-rehearsal.XXXXXX")"
target_dir="$work/target"
mkdir -p "$target_dir"
hide_profile=""
cleanup() {
    if [[ -n "$hide_profile" ]]; then
        rm -f "$hide_profile"
    fi
    if [[ "${CADPAD_REHEARSAL_KEEP:-0}" == 1 ]]; then
        echo "kept rehearsal directory: $work"
    else
        rm -rf "$work"
    fi
}
trap cleanup EXIT

occt_hidden="$root/target/occt"
use_sandbox=0
if [[ -d "$occt_hidden" ]]; then
    if ! command -v sandbox-exec >/dev/null 2>&1; then
        fail "target/occt exists but sandbox-exec is unavailable; cannot hide OCCT from the rehearsal"
    fi
    use_sandbox=1
    hide_profile="$(mktemp "${TMPDIR:-/tmp}/cadpad-c2-no-occt.XXXXXX")"
    printf '(version 1)\n(allow default)\n(deny file-read* (subpath "%s"))\n' "$occt_hidden" > "$hide_profile"
fi

occt_env_vars=(
    OCCT_INCLUDE_DIR
    OCCT_LIB_DIR
    OCCT_BUILD_ROOT
    OCCT_ROOT
    OCCT_DIR
    OCCT_HOME
    OpenCASCADE_DIR
    CASROOT
    CADPAD_NATIVE_WORKER
    CADPAD_KERNEL_PRODUCER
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

echo "== C2 cutover rehearsal =="
echo "repo: $root"
echo "work: $work"
echo "target: $target_dir"
if [[ "$use_sandbox" == 1 ]]; then
    echo "occt hiding: sandbox-exec denies reads of $occt_hidden"
    if run_env test -e "$occt_hidden/install/lib"; then
        fail "could not hide $occt_hidden from rehearsal commands"
    fi
else
    echo "occt hiding: no repo target/occt directory present"
fi
echo "occt env: ${occt_env_vars[*]} unset"
echo "cargo mode: --locked --offline"
echo

echo "-- copy V5 legacy fixtures to the rehearsal workspace --"
mkdir -p "$work/v5-fixtures" "$work/v5-pristine"
cp -R "$fixtures_src/." "$work/v5-fixtures/"
cp -R "$fixtures_src/." "$work/v5-pristine/"
snapshot_tree "$fixtures_src" "$work/repo-fixtures.snapshot"
snapshot_tree "$work/v5-fixtures" "$work/fixtures.snapshot"
snapshot_tree "$work/v5-pristine" "$work/pristine.snapshot"
compare_snapshots "$work/repo-fixtures.snapshot" "$work/fixtures.snapshot" "copied V5 fixtures"
compare_snapshots "$work/repo-fixtures.snapshot" "$work/pristine.snapshot" "pristine V5 fixture backup"
echo

echo "-- build isolated candidate worker --"
run_env cargo build --locked --offline -p cadpad-candidate-worker --bin cadpad-native-worker-candidate
worker="$target_dir/debug/cadpad-native-worker-candidate"
[[ -x "$worker" ]] || fail "candidate worker binary missing at $worker"
echo "candidate worker: $worker"
if find "$target_dir" -type f \( -name 'cadpad-native-worker' -o -name 'libTK*.dylib' -o -name 'libTK*.so' \) | grep -q .; then
    fail "OCCT worker or TK library was built in the isolated target"
fi
echo "OK: isolated target contains no OCCT worker or TK library"
echo

echo "-- legacy_fixtures: migration twice, save/reopen, undo/redo, interrupted save, preservation --"
legacy_log="$work/legacy_fixtures.log"
if ! run_env env CADPAD_FORCE_CANDIDATE=1 CADPAD_CANDIDATE_WORKER="$worker" \
    cargo test --locked --offline -p cadpad-core --test legacy_fixtures -- --nocapture --test-threads=1 2>&1 | tee "$legacy_log"; then
    fail "legacy_fixtures tests failed"
fi
required_tests=(
    legacy_fixture_manifest_and_frozen_bytes_match_checked_in_projects
    legacy_native_document_compiles_without_rebinding_and_pinned_links_fail_closed
    legacy_generator_approval_is_bound_to_source_digest_and_never_inherited
    legacy_missing_or_changed_generator_approval_blocks_generation
    legacy_python_project_scans_migrates_twice_and_preserves_source_bytes
    legacy_native_project_migration_preserves_metadata_undoes_and_reopens
    legacy_project_interrupted_save_preserves_last_complete_state_and_reopens
    stale_fingerprint_projects_fail_closed_without_rewriting_bytes
)
for name in "${required_tests[@]}"; do
    grep -Fq "test $name ... ok" "$legacy_log" || fail "legacy_fixtures did not pass $name"
done
if grep -q '^test result: FAILED' "$legacy_log"; then
    fail "legacy_fixtures reported a failure"
fi
legacy_passed="$(awk '/^test result: ok\./ { for (i = 1; i <= NF; i++) if ($i == "passed;") sum += $(i - 1) } END { print sum + 0 }' "$legacy_log")"
[[ "$legacy_passed" -gt 0 ]] || fail "legacy_fixtures executed zero passing tests"
if grep -q 'skipping worker-dependent legacy check' "$legacy_log"; then
    echo "NOTE: worker-dependent legacy assembly geometry test skipped in no-OCCT isolation"
fi
echo "OK: legacy_fixtures executed $legacy_passed passing tests; all required workflow tests passed"
echo

echo "-- candidate_slice: forced candidate geometry (no fallback to OCCT) --"
slice_log="$work/candidate_slice.log"
if ! run_env env CADPAD_FORCE_CANDIDATE=1 CADPAD_CANDIDATE_WORKER="$worker" \
    cargo test --locked --offline -p cadpad-core --test candidate_slice -- --nocapture --test-threads=1 2>&1 | tee "$slice_log"; then
    fail "candidate_slice failed with forced candidate worker"
fi
if grep -q 'skipping: build cadpad-candidate-worker first' "$slice_log"; then
    fail "candidate_slice skipped because the candidate worker was missing"
fi
grep -Fq 'test forced_candidate_worker_builds_inspects_edits_exports_and_rebuilds ... ok' "$slice_log" \
    || fail "candidate_slice did not pass its forced-candidate test"
grep -Eq '^test result: ok\. 1 passed; 0 failed' "$slice_log" \
    || fail "candidate_slice did not execute exactly one passing test"
echo "OK: candidate_slice executed 1 passing test with forced candidate worker"
echo

echo "-- verify original and copied fixtures stayed untouched by the tests --"
snapshot_tree "$fixtures_src" "$work/repo-after-tests.snapshot"
snapshot_tree "$work/v5-fixtures" "$work/copy-after-tests.snapshot"
snapshot_tree "$work/v5-pristine" "$work/pristine-after-tests.snapshot"
compare_snapshots "$work/repo-fixtures.snapshot" "$work/repo-after-tests.snapshot" "repository V5 fixtures"
compare_snapshots "$work/repo-fixtures.snapshot" "$work/copy-after-tests.snapshot" "rehearsal V5 fixture copy"
compare_snapshots "$work/repo-fixtures.snapshot" "$work/pristine-after-tests.snapshot" "pristine V5 fixture backup"
echo

echo "-- rehearse restoration from the untouched previous-release copy --"
printf '\n// simulated interrupted write during rehearsal\n' \
    >> "$work/v5-fixtures/native_legacy_project/legacy_assembly.cadpad"
: > "$work/v5-fixtures/native_legacy_project/.cadpad/.cadpad-interrupted.tmp"
snapshot_tree "$work/v5-fixtures" "$work/mutated.snapshot"
if diff -q "$work/fixtures.snapshot" "$work/mutated.snapshot" >/dev/null; then
    fail "simulated interrupted write was not detected as a difference"
fi
echo "OK: simulated partial write detected as a snapshot difference"
rm -rf "$work/v5-fixtures"
cp -R "$work/v5-pristine/." "$work/v5-fixtures/"
snapshot_tree "$work/v5-fixtures" "$work/restored.snapshot"
compare_snapshots "$work/fixtures.snapshot" "$work/restored.snapshot" "restored V5 fixture copy"
echo

echo "PASS: C2 cutover rehearsal completed without OCCT"
