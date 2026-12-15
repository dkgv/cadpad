"""Inventory and signature verification for macOS candidate resources."""
from __future__ import annotations

import hashlib
import os
from pathlib import Path
import subprocess

MAGIC = {b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf", b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca", b"\xca\xfe\xba\xbf"}
HELPER_NAMES = {"cadpad-native-worker", "cadpad-worker-guard", "cadpad-mcp", "cadpad-worker"}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def inventory(root: Path) -> dict[str, dict]:
    """Capture bytes, executable modes and symlinks; no external link may ship."""
    entries: dict[str, dict] = {}
    root = root.resolve(strict=True)
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        if path.is_symlink():
            if not path.resolve(strict=True).is_relative_to(root):
                raise RuntimeError(f"Runtime symlink leaves resource directory: {relative}")
            entries[relative] = dict(kind="symlink", target=os.readlink(path))
        elif path.is_file():
            entries[relative] = dict(
                kind="file",
                bytes=path.stat().st_size,
                sha256=sha256(path),
                executable=bool(path.stat().st_mode & 0o111),
            )
        elif not path.is_dir():
            raise RuntimeError(f"Special runtime resource: {relative}")
    return entries


def is_macho(path: Path) -> bool:
    if not path.is_file() or path.is_symlink():
        return False
    with path.open("rb") as stream:
        return stream.read(4) in MAGIC


def is_signed_artifact(relative: str, entry: dict) -> bool:
    if entry.get("kind") != "file":
        return False
    name = Path(relative).name
    return name.endswith(".dylib") or name.endswith(".so") or name in HELPER_NAMES


def verify_codesign(path: Path) -> None:
    result = subprocess.run(
        ["/usr/bin/codesign", "--verify", "--strict", str(path)],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise RuntimeError(f"Code signature verification failed for {path}: {detail}")


def verify_signed_inventory(
    expected: dict[str, dict],
    actual: dict[str, dict],
    resources: Path,
    *,
    signature_verifier=verify_codesign,
) -> dict:
    """Verify unsigned content byte-for-byte and signed artifacts via presence + signature."""
    missing = sorted(set(expected) - set(actual))
    if missing:
        raise RuntimeError(f"Missing runtime resource(s) after signing: {', '.join(missing[:10])}")
    unexpected = sorted(set(actual) - set(expected))
    if unexpected:
        raise RuntimeError(f"Unexpected runtime resource(s) after signing: {', '.join(unexpected[:10])}")

    signed_libraries = []
    signed_helpers = []
    unsigned_verified = 0

    for relative, exp_entry in sorted(expected.items()):
        act_entry = actual[relative]
        if is_signed_artifact(relative, exp_entry):
            if act_entry.get("kind") != "file" or act_entry.get("executable") != exp_entry.get("executable"):
                raise RuntimeError(f"Signed artifact metadata mismatch for {relative}")
            signature_verifier(resources / relative)
            if Path(relative).name.endswith(".dylib"):
                signed_libraries.append(relative)
            else:
                signed_helpers.append(relative)
        else:
            if act_entry != exp_entry:
                raise RuntimeError(f"Unsigned runtime resource changed during signing: {relative}")
            unsigned_verified += 1

    return dict(
        signed_libraries=len(signed_libraries),
        signed_helpers=len(signed_helpers),
        unsigned_verified=unsigned_verified,
        changed_signed_hashes=sum(
            1 for p in signed_libraries + signed_helpers if actual[p]["sha256"] != expected[p]["sha256"]
        ),
    )
