#!/bin/bash
# C3 removal inventory: scan the repository for OCCT build, discovery, worker,
# runtime, packaging, test and documentation references and print categorized
# counts and paths. This script is read-only and deletes nothing; candidate
# parity is incomplete, so OCCT sources and build inputs must stay in place.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

work="$(mktemp -d "${TMPDIR:-/tmp}/cadpad-c3-inventory.XXXXXX")"
cleanup() {
    rm -rf "$work"
}
trap cleanup EXIT

pattern='occt|opencascade|CASROOT|libTK|TKernel|build-occt|cadpad-native-kernel|CADPAD_NATIVE_WORKER|cadpad-native-worker([^-]|$)'
matched="$work/matched.tsv"
: > "$matched"

find . \
    \( -path './.git' -o -path './target' -o -path '*/target' -o -path '*/node_modules' -o -path './.pnpm-store' \
       -o -path './refs' -o -path './.pi' -o -path './.claude' -o -path './apps/desktop/dist' \
       -o -path './docs/kernel-decisions/C3-removal-inventory.md' \) -prune -o \
    -type f ! -path './scripts/inventory_occt.sh' -print0 |
while IFS= read -r -d '' file; do
    rel="${file#./}"
    if grep -IiqE "$pattern" "$file" 2>/dev/null; then
        count="$(grep -IicE "$pattern" "$file" 2>/dev/null || true)"
        printf '%s\t%s\n' "$rel" "$count"
    fi
done | LC_ALL=C sort > "$matched"

classify() {
    local rel="$1"
    case "$rel" in
        crates/native-kernel/*)
            echo "native-worker" ;;
        scripts/build-occt.sh|Makefile|package.json|.gitignore|.github/workflows/*)
            if [[ "$rel" == .github/workflows/* ]]; then
                echo "ci-release-workflows"
            else
                echo "build-scripts-and-hooks"
            fi ;;
        crates/candidate-worker/*|crates/cadpad-kernel/*|scripts/check_no_occt.sh|scripts/rehearse_cutover.sh|scripts/kernel_bench.mjs)
            echo "candidate-and-audit-tooling" ;;
        crates/core/tests/*|fixtures/*)
            echo "tests-and-fixtures" ;;
        Cargo.toml|Cargo.lock|*/Cargo.toml|vendor/*|scripts/frontend_notices.mjs|docs/native-bundle-dependency-report.json)
            echo "dependencies-and-notices" ;;
        crates/core/*)
            echo "core-runtime-router-lookup" ;;
        apps/desktop/*|packages/viewer/*|crates/mcp/*)
            echo "desktop-and-mcp-runtime" ;;
        docs/*|README.md|experiments/*)
            echo "docs-and-experiments" ;;
        *)
            echo "other" ;;
    esac
}

categories=(
    "native-worker|crates/native-kernel (worker.cpp, build.rs, lib/Cargo)"
    "build-scripts-and-hooks|scripts/build-occt.sh, Makefile, package.json, .gitignore"
    "ci-release-workflows|.github/workflows"
    "core-runtime-router-lookup|crates/core/src + crates/core Cargo.toml"
    "desktop-and-mcp-runtime|apps/desktop, packages/viewer, crates/mcp"
    "dependencies-and-notices|Cargo manifests/lock, vendor licenses, notices, dependency report"
    "tests-and-fixtures|core tests and fixtures (legacy identifiers kept for migration)"
    "candidate-and-audit-tooling|candidate crates and no-OCCT audit tooling"
    "docs-and-experiments|docs, README, experiments (update after removal)"
    "other|unclassified references"
)

# Bucket each match into $work/cat-<name>.tsv using the classifier.
while IFS=$'\t' read -r rel count; do
    category="$(classify "$rel")"
    printf '%s\t%s\n' "$rel" "$count" >> "$work/cat-$category.tsv"
done < "$matched"

total_files=0
total_matches=0
while IFS=$'\t' read -r _ count; do
    total_files=$((total_files + 1))
    total_matches=$((total_matches + count))
done < "$matched"

echo "== C3 OCCT removal inventory =="
echo "repo: $root"
echo "pattern (case-insensitive): $pattern"
echo "excluded: .git/, target/, */target/, node_modules/, .pnpm-store/, refs/, .pi/, .claude/, apps/desktop/dist/, docs/kernel-decisions/C3-removal-inventory.md, scripts/inventory_occt.sh"
echo "matched files: $total_files, pattern matches: $total_matches"
echo "note: read-only inventory; nothing is removed because candidate parity is incomplete"
echo

for entry in "${categories[@]}"; do
    name="${entry%%|*}"
    label="${entry#*|}"
    bucket="$work/cat-$name.tsv"
    files=0
    matches=0
    if [[ -f "$bucket" ]]; then
        while IFS=$'\t' read -r _ count; do
            files=$((files + 1))
            matches=$((matches + count))
        done < "$bucket"
    fi
    echo "CATEGORY: $name — $label"
    echo "  files: $files, matches: $matches"
    if [[ -f "$bucket" ]]; then
        while IFS=$'\t' read -r rel count; do
            printf '  %s (%s)\n' "$rel" "$count"
        done < "$bucket"
    fi
    echo
done

echo "-- dependency and notice artifacts --"
for path in \
    docs/native-bundle-dependency-report.json \
    vendor/nlohmann/LICENSE.MIT \
    Cargo.lock \
    crates/core/Cargo.toml \
    scripts/frontend_notices.mjs \
    .github/workflows/release.yml
do
    if [[ -f "$path" ]]; then
        hits="$(grep -IicE "$pattern" "$path" 2>/dev/null || true)"
        printf '  %s: present, pattern matches: %s\n' "$path" "$hits"
    else
        printf '  %s: absent\n' "$path"
    fi
done
echo

echo "-- local cached OCCT build inputs (untracked; must be removed only after C3 parity) --"
if [[ -d target/occt ]]; then
    occt_files="$(find target/occt -type f | wc -l | tr -d ' ')"
    occt_size="$(du -sh target/occt 2>/dev/null | awk '{print $1}')"
    echo "  target/occt: present ($occt_files files, $occt_size)"
    for path in \
        target/occt/install/include/opencascade \
        target/occt/install/lib \
        target/occt/build \
        target/occt/occt-7.8.1.tar.gz
    do
        if [[ -e "$path" ]]; then
            printf '    present: %s\n' "$path"
        else
            printf '    absent: %s\n' "$path"
        fi
    done
else
    echo "  target/occt: absent"
fi
worker_out="$(find target -type f -name 'cadpad-native-worker' 2>/dev/null | LC_ALL=C sort || true)"
if [[ -n "$worker_out" ]]; then
    echo "  built OCCT worker binaries:"
    printf '%s\n' "$worker_out" | while IFS= read -r path; do
        printf '    %s\n' "$path"
    done
else
    echo "  built OCCT worker binaries: none under target/"
fi
echo

echo "-- summary --"
echo "categorization is path-based; review each file before C3 removal."
echo "legacy identifiers in fixtures, protocol fixtures and migration data stay until replaced."
