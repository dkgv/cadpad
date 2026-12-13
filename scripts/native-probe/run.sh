#!/bin/bash
# Run from the repository root after uv sync --locked --python 3.12.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$PWD/.venv/lib/python3.12/site-packages/OCP/.dylibs"
test -f "$lib/libTKernel.7.8.1.dylib" || { echo "Expected the macOS OCP 7.8.1 wheel"; exit 1; }
archive="$tmp/occt.tar.gz"
if [[ -n "${OCCT_ARCHIVE:-}" ]]; then
    cp "$OCCT_ARCHIVE" "$archive"
else
    curl -fsSL https://codeload.github.com/Open-Cascade-SAS/OCCT/tar.gz/refs/tags/V7_8_1 -o "$archive"
fi
echo "7321af48c34dc253bf8aae3f0430e8cb10976961d534d8509e72516978aa82f5  $archive" | shasum -a 256 -c -
tar -xzf "$archive" -C "$tmp" OCCT-7_8_1/src
.venv/bin/python - "$tmp" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1]).resolve()
inc = root / "include"
inc.mkdir()
for header in (root / "OCCT-7_8_1/src").glob("*/*"):
    if header.suffix in {".h", ".hxx", ".lxx", ".gxx"}:
        (inc / header.name).symlink_to(header)
PY
clang++ -O2 -std=c++17 -isystem "$tmp/include" scripts/native-probe/probe.cpp \
    "$lib"/lib{TKPrim,TKBO,TKTopAlgo,TKMesh,TKBRep,TKG3d,TKMath,TKernel}.7.8.1.dylib -o "$tmp/probe"
.venv/bin/python scripts/native-probe/compare.py "$tmp/probe" "$lib"
.venv/bin/python scripts/native-probe/worker.py
