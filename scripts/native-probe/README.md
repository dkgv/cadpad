# Can Cadpad open models faster without Python?

**Recommendation** — test a clean standby worker for Python model opens first. Consider a separate native format if editable feature history, predictable regeneration or removing the Python runtime from a distribution becomes a product goal. A compiled geometry worker alone cannot interpret an existing CadQuery file.

## Measurements

Apple M5, macOS arm64, Python 3.12.14, Cadpad checkout 9e773a9 with the local topology and dependency optimizations. Each row uses five fresh processes per mode after one discarded pair, alternating order. Filesystem caches may be warm. Times are medians, in milliseconds.

| Matched operation | C++ launch to output | Python launch to output | C++ geometry | Python geometry |
| --- | ---: | ---: | ---: | ---: |
| Plate | 22 | 557 | 0.75 | 0.74 |
| Plate with 100 holes | 273 | 809 | 252 | 258 |

Both probes link the same OCCT 7.8.1 libraries. Python imports CadQuery as the worker does, then calls OCP directly to match C++. Each creates a 100 × 100 × 5 mm plate, optionally cuts a compound of 100 cylinders in one Boolean, validates the solid, measures volume, triangulates and counts the triangles. Both match analytical volume and face count. Triangle counts agree at 12 and 25,612. This checks a subset of geometry behavior. It does not establish feature, topology ID, STEP or full display parity. C++ measures the native path without a Rust bridge. Importing only OCP would be a different comparison.

| Actual worker fixture | Fresh process | Already loaded, first build | Idle RSS (MiB) |
| --- | ---: | ---: | ---: |
| Two parts, lever_shoe.py | 592 | 34 | 320 |
| 100 instances, performance_reference/model.py | 667 | 97 | 320 |

The second experiment sends a real build request to the Python protocol and waits for the response including mesh artifact descriptors. Each process executes exactly one project. The existing thumbnail preload flag imports Model before reading requests. A rejected empty object establishes readiness for this experiment. Paired builds returned matching geometry fingerprints. RSS includes shared pages and is not the marginal physical cost. Preloading moves CPU and memory use earlier and wastes work on a miss.

These are two separate comparisons. Neither includes project reads by Rust, entry analysis, admission waits, guardian startup, persistence, Tauri IPC, GPU upload or the first painted frame. The 100 instances share geometry. This is not a test of 100 unique complex parts. A repeat run had 286 ms native and 283 ms Python geometry time for the drilled plate. The small difference is noise.

## Fast path for existing files

1. Correlate the existing model-open timing in apps/desktop/src/workbench.tsx with Rust spans for project snapshot, adapter analysis, worker admission, materialization, build, commit and first interactive frame. Record cold, standby hit, miss and reopened view separately. Compare p50 and p95 on signed builds with representative user projects and memory pressure.
2. Use a single clean standby, triggered when Python models are likely to open. Start with the existing 30-second thumbnail expiry and spare-capacity policy. Share the standby budget with thumbnails. No project imports, speculative project execution or reuse of a process that has run user code. Fall back immediately when unavailable. After a successful build retain the worker under the normal revision policy.
3. Resolve the ownership issue before adopting a standby. In crates/core/src/project_entry.rs the thumbnail runtime owns temporary source and cache directories. In crates/core/src/lib.rs a build materializes a job snapshot and writes to artifacts/<workspace>/<revision>. Worker paths, leases and containment are set at launch. Prototype an isolated staging directory with verified artifact publication and a lifetime covering later inspection and remesh. Validate how subsequent writes reach the revision cache. Do not broaden filesystem access or drop the lease. If that proves costly, launch the revision worker as soon as its paths are reserved and overlap imports with staging instead. That only hides the overlapping time.
4. Keep native_admission.rs cancellation, slot and RAM limits. Test concurrent opens, closing during preparation, failed imports, memory eviction, remesh, recovery, export and cleanup. Measure hit rate and idle energy. A standby that saves 550 ms on 20% of opens only saves about 110 ms on average before overhead.
5. For repeat opens, reuse verified display artifacts as a provisional view while rebuilding exact state. Include entry, builder, input snapshot, assets, parameters, dependencies and producer versions in the key. Arbitrary Python can read external state. Keep the preview visibly provisional and disable picking, measurements and exports until the correct revision commits. Discard it on failure or source change. Prefer existing validated view reuse when available.

## Native path if the product needs it

Keep Rust in charge of documents, revisions, jobs, resource limits and the existing viewer contract. Add a separate worker process with a small C++ OCCT interface. Keep shapes inside that process, catch kernel errors there, and pass typed operation requests and artifact handles across the boundary. This preserves crash isolation and cancellation. The [Rust binding project](https://github.com/bschwind/opencascade-rs) describes its high-level API as evolving. Evaluate its pinned OCCT compatibility, history access, triangulation, exception handling and packaging before adopting it. The probe uses C++ directly to avoid changing two variables at once.

A narrow first slice could support a parameterized plate, a hole pattern and named output. Give nodes stable IDs, units, explicit inputs and a schema version. Validate finite ranges, acyclicity and operation budgets. Have the assistant edit nodes through typed tools. Initially evaluate the same graph with CadQuery as a reference and compare a native evaluator. Cache a node by operation, parameters, upstream digests and kernel version. Keep pose changes outside local solid geometry. Never infer a general graph from arbitrary Python loops, imports or side effects.

Acceptance gates for a second backend:

- Emit the mesh buffers and topology spans used by the viewer, exact bounds, volume, area, names and locations. Test face and edge picks against exact geometry, including seam and pole edges.
- Preserve revision-scoped references. Track generated, modified and deleted topology through operations. When a face splits or disappears, surface ambiguity. A stable feature ID alone cannot preserve a face selection. See [OCCT naming and shape evolution](https://dev.opencascade.org/doc/overview/html/occt_user_guides__ocaf.html).
- Pin a producer per revision. Test fresh-process rebuilds, display repair, undo, reopened documents and fingerprint drift against crates/core/src/recovery.rs. Never silently reinterpret old fingerprints. Compare equivalent solids across engines by dimensions, volume, sections and selections, since equivalent construction can serialize differently.
- Round-trip STEP and STL, validate units and placements, and check inspection, edge tracing, requirements, fit, collision, annotations and assistant edits. Gate unsupported operations explicitly. The current Python protocol also serves source discovery, mesh reconciliation and export. Removing Python from the app requires replacing or retiring those paths.
- Verify standalone libraries, dependency paths, code signing, notices, bundle size and clean-machine startup. Linking the development wheel's libraries is an experiment only. A dual backend still ships Python unless compatibility becomes a separate optional installation.

A mesh-only snapshot can preserve appearance. STEP can preserve a solid for further work. Neither recovers the original script's parameters, constraints or design intent. Preserve the editable original for existing projects.

## Reproduce

From the repository root on Apple Silicon with Xcode command line tools and the locked Python environment, run:

```sh
bash scripts/native-probe/run.sh
```

This downloads the [OCCT V7_8_1 source archive](https://github.com/Open-Cascade-SAS/OCCT/tree/V7_8_1), checks its digest, compiles in a temporary directory and runs both comparisons. Set OCCT_ARCHIVE to an existing matching archive to run offline. To run only the worker comparison, use `.venv/bin/python scripts/native-probe/worker.py`. It runs only the two trusted repository fixtures outside the desktop guardian.
