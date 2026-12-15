#!/bin/sh
# Build and run the L02-L05 research report (research track; publishes nothing).
#
#   scripts/native-research/run.sh [output-file]
#
# The prototype module is compiled standalone with `rustc`, so the runner needs no
# cargo build, no OCCT worker and no network. Fixtures are read from the repository
# root, which is why this script changes into it first.
set -eu

root="$(cd "$(dirname "$0")/../.." && pwd)"
binary="${TMPDIR:-/tmp}/native_research_report"
output="${1:-}"

rustc --edition 2024 -O "$root/scripts/native-research/report.rs" -o "$binary"

if [ -n "$output" ]; then
  cd "$root"
  "$binary" "$output"
  echo "wrote $output"
else
  cd "$root"
  "$binary"
fi
