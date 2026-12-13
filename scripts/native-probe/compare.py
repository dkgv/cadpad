"""Measure launch to first output separately from timed geometry work."""
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

native = Path(sys.argv[1]).resolve()
lib = Path(sys.argv[2]).resolve()
python = Path(__file__).with_name("probe.py")
for n in (0, 10):
    samples = {"native": [], "python": []}
    counts = set()
    for trial in range(6):
        for mode in (list(samples) if trial % 2 == 0 else list(reversed(samples))):
            env = os.environ.copy()
            if mode == "native":
                cmd = [native, str(n)]
                env["DYLD_LIBRARY_PATH"] = str(lib)
            else:
                cmd = [sys.executable, python, str(n)]
            start = time.perf_counter()
            with subprocess.Popen(cmd, stdout=subprocess.PIPE, env=env) as proc:
                line = proc.stdout.readline()
                wall = 1000 * (time.perf_counter() - start)
                if proc.wait():
                    raise RuntimeError(cmd)
            faces, triangles, volume, work = map(float, line.split())
            assert faces == 6 + n*n and triangles > 0
            assert math.isclose(volume, 50000 - n*n*20*math.pi, abs_tol=1e-6)
            counts.add((int(faces), int(triangles)))
            if trial:
                samples[mode].append((wall, work))
    assert len(counts) == 1
    print(n*n, "holes, (faces, triangles)", counts.pop())
    for name, rows in samples.items():
        print(name, "median ms (launch to output, geometry)",
              *(round(statistics.median(col), 2) for col in zip(*rows)))
