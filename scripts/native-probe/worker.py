"""Compare a fresh worker with a clean preloaded worker, one build per process."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

root = Path(__file__).resolve().parents[2]


def run(fixture, warm):
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp, "source")
        source.mkdir()
        (source / "model.py").write_bytes((root / "fixtures" / fixture).read_bytes())
        cmd = [sys.executable, "-m", "cadpad_worker", "--cache", str(Path(tmp, "cache")),
               "--generation", "bench"]
        env = dict(os.environ, PYTHONPATH=str(root / "python"), PYTHONUNBUFFERED="1",
                   PYTHONNOUSERSITE="1", PYTHONDONTWRITEBYTECODE="1", PYTHONSAFEPATH="1")
        request = json.dumps(dict(id=1, jsonrpc="2.0", protocol_version=1,
                                  worker_generation="bench", revision="test", method="build",
                                  params=dict(source_root=str(source)))) + "\n"
        rss = 0
        if warm:
            cmd.append("--preload-thumbnail")
        start = time.perf_counter()
        with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True, env=env) as proc:
            if warm:
                # A rejected empty object acknowledges the read loop without running a model.
                proc.stdin.write("{}\n")
                proc.stdin.flush()
                assert "error" in json.loads(proc.stdout.readline())
                rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(proc.pid)]))
                start = time.perf_counter()
            proc.stdin.write(request)
            proc.stdin.flush()
            reply = json.loads(proc.stdout.readline())
            ms = (time.perf_counter() - start) * 1000
            proc.stdin.close()
            if "error" in reply:
                raise RuntimeError(reply["error"])
            parts = reply["result"]["parts"]
            assert parts and all(p["mesh"]["buffers"] for p in parts)
            return ms, rss / 1024, [p["geometry_fingerprint"] for p in parts]


for fixture in ["lever_shoe.py", "performance_reference/model.py"]:
    cold, warm, memory = [], [], []
    for trial in range(6):
        pair = {w: run(fixture, w) for w in ([True, False] if trial % 2 else [False, True])}
        assert pair[True][2] == pair[False][2]
        if trial:
            cold.append(pair[False][0])
            warm.append(pair[True][0])
            memory.append(pair[True][1])
    print(fixture, "median cold ms, preloaded ms, idle RSS MiB",
          *(round(statistics.median(col), 1) for col in (cold, warm, memory)), flush=True)
