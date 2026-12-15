#!/bin/bash
# Build the pinned OCCT kernel used by the native worker. Run from the
# repository root on Apple Silicon with cmake and ninja on PATH
# (brew install cmake ninja).
set -euo pipefail
version=7.8.1
sha256=7321af48c34dc253bf8aae3f0430e8cb10976961d534d8509e72516978aa82f5
root="${OCCT_BUILD_ROOT:-$PWD/target/occt}"
archive="$root/occt-$version.tar.gz"
source="$root/OCCT-$version"
mkdir -p "$root"
if [[ ! -f "$archive" ]]; then
    curl -fsSL "https://codeload.github.com/Open-Cascade-SAS/OCCT/tar.gz/refs/tags/V7_8_1" -o "$archive"
fi
echo "$sha256  $archive" | shasum -a 256 -c -
if [[ ! -d "$source" ]]; then
    tar -xzf "$archive" -C "$root"
fi
cmake_bin="${CMAKE_BIN:-$(command -v cmake)}"
ninja_bin="${NINJA_BIN:-$(command -v ninja)}"
PATH="$(dirname "$ninja_bin"):$PATH" "$cmake_bin" -S "$source" -B "$root/build" -G Ninja \
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$root/install" \
    -DBUILD_MODULE_Visualization=OFF -DBUILD_MODULE_Draw=OFF -DBUILD_MODULE_DETools=OFF \
    -DUSE_FREEIMAGE=OFF -DUSE_FFMPEG=OFF -DUSE_TBB=OFF -DUSE_OPENVR=OFF \
    -DUSE_DRACO=OFF -DUSE_RAPIDJSON=OFF -DUSE_FREETYPE=OFF
PATH="$(dirname "$ninja_bin"):$PATH" "$ninja_bin" -C "$root/build"
PATH="$(dirname "$ninja_bin"):$PATH" "$ninja_bin" -C "$root/build" install
mkdir -p "$root/install/share/licenses"
cp "$source/LICENSE_LGPL_21.txt" "$root/install/share/licenses/OCCT-LGPL-2.1.txt"
cp "$source/OCCT_LGPL_EXCEPTION.txt" "$root/install/share/licenses/OCCT-LGPL-Exception.txt"
echo "OCCT installed at $root/install"
echo "cargo reads target/occt/install automatically, or set OCCT_INCLUDE_DIR/OCCT_LIB_DIR"
