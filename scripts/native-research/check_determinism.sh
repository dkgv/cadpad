#!/bin/sh
# Run the L02-L05 research report twice and diff it after masking timings and peak RSS.
#
#   scripts/native-research/check_determinism.sh
#
# The document claims two runs agree in every line except timings. This script is the
# check behind that claim: every other byte of the two reports has to match.
set -eu

root="$(cd "$(dirname "$0")/../.." && pwd)"
first="${TMPDIR:-/tmp}/native_research_a.txt"
second="${TMPDIR:-/tmp}/native_research_b.txt"

"$root/scripts/native-research/run.sh" "$first" >/dev/null
"$root/scripts/native-research/run.sh" "$second" >/dev/null

mask() {
  sed -E \
    -e 's/(validated_in_ms|extracted_in_ms|l03_measured_in_ms|measured_in_ms|process_peak_rss_mib)=[^ ]+/\1=<timing>/g' \
    "$1"
}

mask "$first" > "${first%.txt}.masked"
mask "$second" > "${second%.txt}.masked"

if diff -u "${first%.txt}.masked" "${second%.txt}.masked"; then
  echo "deterministic: the two reports agree outside timings and peak RSS"
else
  echo "non-deterministic: the two reports differ outside timings and peak RSS" >&2
  exit 1
fi
