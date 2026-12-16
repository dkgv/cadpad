#!/usr/bin/env node
// Kernel benchmark manifest validator and native_benchmark runner.
// Usage:
//   node scripts/kernel_bench.mjs validate
//   node scripts/kernel_bench.mjs run --out /tmp/native-bench.json --csv /tmp/native-bench.csv
//
// The native_benchmark example emits aggregate p50/p95/max rows over 5 samples,
// not per-iteration samples. The CSV emitted here is therefore an aggregate row
// CSV and is labelled as such; it is not the raw per-sample CSV required by V4.
import fs from 'node:fs';
import path from 'node:path';
import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const manifestPath = path.join(repo, 'fixtures/kernel/bench/manifest.json');

function fail(message) {
  console.error(`kernel_bench: ${message}`);
  process.exitCode = 1;
  throw new Error(message);
}

function readManifest() {
  const text = fs.readFileSync(manifestPath, 'utf8');
  const manifest = JSON.parse(text);
  if (manifest.schema !== 'cadpad.kernel-bench-manifest/1') {
    fail(`unexpected manifest schema: ${manifest.schema}`);
  }
  return manifest;
}

function requireKeys(object, keys, label) {
  for (const key of keys) {
    if (!(key in object)) fail(`${label} is missing key ${key}`);
  }
}

function validate() {
  const manifest = readManifest();
  requireKeys(manifest, ['reports', 'occt_baseline', 'p1', 'p9', 'p11'], 'manifest');
  for (const [id, rel] of Object.entries(manifest.reports)) {
    const full = path.join(repo, rel);
    if (!fs.existsSync(full)) fail(`report ${id} path does not exist: ${rel}`);
  }
  const sourceFiles = manifest.provenance?.existing_occt_baseline?.files ?? [];
  if (sourceFiles.length === 0) fail('provenance.existing_occt_baseline.files is empty');
  for (const rel of sourceFiles) {
    if (!fs.existsSync(path.join(repo, rel))) {
      fail(`baseline source file does not exist: ${rel}`);
    }
  }
  const requiredGroups = manifest.p9?.required_groups ?? [];
  const expectedGroups = ['rebuild', 'boolean', 'conversion', 'viewport', 'end_to_end_edit'];
  for (const group of expectedGroups) {
    if (!requiredGroups.includes(group)) fail(`p9.required_groups is missing ${group}`);
  }
  const workloads = manifest.p9?.workloads ?? [];
  if (workloads.length === 0) fail('p9.workloads is empty');
  const ids = new Set();
  const groupsSeen = new Set();
  for (const workload of workloads) {
    requireKeys(workload, ['id', 'group', 'status', 'description', 'timing_boundary'], `p9 workload ${workload.id}`);
    if (ids.has(workload.id)) fail(`duplicate workload id: ${workload.id}`);
    ids.add(workload.id);
    if (!expectedGroups.includes(workload.group)) fail(`unknown workload group: ${workload.group}`);
    groupsSeen.add(workload.group);
    if (workload.command && (workload.command.includes('scripts/benchmark_native.py') || workload.command.includes('scripts/benchmarks/'))) {
      fail(`workload ${workload.id} refers to a script/path absent from this checkout`);
    }
    for (const key of ['raw_samples_csv', 'raw_samples_template_csv']) {
      const rel = workload[key];
      if (rel && !fs.existsSync(path.join(repo, rel))) {
        fail(`workload ${workload.id} ${key} does not exist: ${rel}`);
      }
    }
  }
  for (const group of expectedGroups) {
    if (!groupsSeen.has(group)) fail(`no p9 workload defines group ${group}`);
  }
  const p11 = manifest.p11;
  requireKeys(p11, ['label', 'replication_attempt', 'set_a', 'adversarial', 'mesh_seeding'], 'p11');
  if (p11.label !== 'replication_attempt' || p11.replication_attempt !== true) {
    fail('p11 must be explicitly labelled replication_attempt');
  }
  const setA = p11.set_a;
  requireKeys(setA, ['label', 'seed', 'source_dataset', 'model_ids', 'transforms', 'pairs', 'operations', 'occt_baseline'], 'p11.set_a');
  if (typeof setA.seed !== 'number' || !Number.isInteger(setA.seed)) fail('p11.set_a.seed must be an integer');
  if (setA.label !== 'replication_attempt') fail('p11.set_a.label must be replication_attempt');
  if (!Array.isArray(setA.pairs) || setA.pairs.length === 0) fail('p11.set_a.pairs must be a non-empty array');
  for (const pair of setA.pairs) {
    requireKeys(pair, ['pair', 'model_a_id', 'model_b_id', 'transform_a', 'transform_b'], `p11.set_a pair ${pair.pair}`);
    for (const side of ['transform_a', 'transform_b']) {
      requireKeys(pair[side], ['translation_mm', 'rotation_xyzw'], `p11.set_a pair ${pair.pair}.${side}`);
      if (!Array.isArray(pair[side].translation_mm) || pair[side].translation_mm.length !== 3) {
        fail(`p11.set_a pair ${pair.pair}.${side}.translation_mm must have 3 components`);
      }
      if (!Array.isArray(pair[side].rotation_xyzw) || pair[side].rotation_xyzw.length !== 4) {
        fail(`p11.set_a pair ${pair.pair}.${side}.rotation_xyzw must have 4 components`);
      }
    }
    if ((pair.model_a_id === null || pair.model_b_id === null) && pair.model_ids_availability !== 'unavailable') {
      fail(`p11.set_a pair ${pair.pair} has null model IDs but is not marked unavailable`);
    }
  }
  const sourceDataset = setA.source_dataset;
  if (sourceDataset.availability !== 'available' && !sourceDataset.reason) {
    fail('p11.set_a.source_dataset must explain unavailable data');
  }
  for (const [key, rel] of Object.entries(p11.raw_samples_csv ?? {})) {
    if (key === 'note') continue;
    if (!fs.existsSync(path.join(repo, rel))) fail(`p11.raw_samples_csv.${key} does not exist: ${rel}`);
  }
  const adversarial = p11.adversarial;
  requireKeys(adversarial, ['seed', 'pairs'], 'p11.adversarial');
  if (typeof adversarial.seed !== 'number' || !Number.isInteger(adversarial.seed)) fail('p11.adversarial.seed must be an integer');
  if (!Array.isArray(adversarial.pairs) || adversarial.pairs.length === 0) fail('p11.adversarial.pairs must be a non-empty array');
  for (const pair of adversarial.pairs) {
    requireKeys(pair, ['id', 'kind', 'model_a_id', 'model_b_id', 'models', 'transforms'], `adversarial pair ${pair.id}`);
    for (const side of ['model_a', 'model_b']) {
      if (!pair.models[side]) fail(`adversarial pair ${pair.id} is missing models.${side}`);
    }
    for (const side of ['model_a', 'model_b']) {
      const transform = pair.transforms[side];
      if (!transform) fail(`adversarial pair ${pair.id} is missing transforms.${side}`);
      if (!Array.isArray(transform.translation_mm) || transform.translation_mm.length !== 3) {
        fail(`adversarial pair ${pair.id} transforms.${side}.translation_mm must have 3 components`);
      }
      if (!Array.isArray(transform.rotation_xyzw) || transform.rotation_xyzw.length !== 4) {
        fail(`adversarial pair ${pair.id} transforms.${side}.rotation_xyzw must have 4 components`);
      }
    }
  }
  const summary = {
    schema: manifest.schema,
    status: manifest.status,
    reports: manifest.reports,
    p9_groups: requiredGroups,
    p9_workloads: workloads.length,
    p9_workload_ids: workloads.map(workload => workload.id),
    p11_label: p11.label,
    p11_set_a_pairs: setA.pairs.length,
    p11_set_a_model_ids_available: setA.pairs.some(pair => pair.model_a_id !== null || pair.model_b_id !== null),
    p11_adversarial_pairs: adversarial.pairs.length,
    validation: 'passed'
  };
  console.log(JSON.stringify(summary, null, 2));
}

function csvCell(value) {
  if (value === null || value === undefined) return '';
  const text = String(value);
  return /[",\n\r]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

function statsRow(report, group, workloadId, rowName, stats, note = '') {
  if (!stats || typeof stats !== 'object') return null;
  return {
    source: 'crates/core/examples/native_benchmark.rs fresh run',
    run: report.recorded_at ?? '',
    kernel: `OCCT native worker (${report.revision ?? 'unknown revision'})`,
    workload_group: group,
    workload_id: workloadId,
    row: rowName,
    samples: stats.samples ?? '',
    p50_ms: stats.p50_ms ?? '',
    p95_ms: stats.p95_ms ?? '',
    max_ms: stats.max_ms ?? '',
    note
  };
}

function runBenchmark(options) {
  const manifest = readManifest();
  const args = ['run', '--release', '-p', 'cadpad-core', '--example', 'native_benchmark'];
  const child = spawnSync('cargo', args, {cwd: repo, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024});
  if (child.error) fail(`could not run cargo: ${child.error.message}`);
  if (child.status !== 0) {
    fail(`native_benchmark exited with status ${child.status}: ${(child.stderr ?? '').trim().slice(-2000)}`);
  }
  let report;
  try {
    report = JSON.parse(child.stdout);
  } catch (error) {
    fail(`native_benchmark stdout is not JSON: ${error.message}`);
  }
  const platform = report.platform ?? {};
  const note = `os=${platform.os ?? report.os ?? ''} arch=${platform.arch ?? report.arch ?? ''} app_checksum=${platform.app_checksum ?? 'null'} aggregate row, not raw per-iteration samples`;
  const rows = [];
  const push = (...args) => {
    const row = statsRow(report, ...args);
    if (row) rows.push(row);
  };
  push('rebuild', 'rebuild.inline_plate', 'cold_open_build', report.cold_open_build, note);
  push('rebuild', 'rebuild.inline_plate', 'repeat_open_build', report.repeat_open_build, note);
  push('end_to_end_edit', 'end_to_end_edit.parameter_hole_edit', 'parameter_edit_rebuild', report.parameter_edit_rebuild, note);
  push('end_to_end_edit', 'end_to_end_edit.parameter_hole_edit', 'undo_rebuild', report.undo_rebuild, note);
  push('viewport', 'viewport.inline_plate_display', 'native_thumbnail', report.native_thumbnail, note);
  push('conversion', 'conversion.plate_step_stl_export', 'step_and_stl_export', report.step_and_stl_export, note);
  const stages = report.stages ?? {};
  push('rebuild', 'rebuild.inline_plate', 'parse', stages.parse, note);
  push('rebuild', 'rebuild.inline_plate', 'compile', stages.compile, note);
  push('rebuild', 'rebuild.inline_plate', 'kernel_cold', stages.kernel_cold, note);
  push('rebuild', 'rebuild.inline_plate', 'kernel_warm', stages.kernel_warm, note);
  push('rebuild', 'rebuild.inline_plate', 'kernel_restart', stages.kernel_restart, note);
  push('rebuild', 'rebuild.inline_plate', 'worker_spawn', stages.worker_spawn, note);
  push('viewport', 'viewport.inline_plate_display', 'tessellation', stages.tessellation, note);
  push('viewport', 'viewport.inline_plate_display', 'display', stages.display, note);
  push('conversion', 'conversion.plate_step_stl_export', 'export_step', stages.export_step, note);
  push('conversion', 'conversion.plate_step_stl_export', 'export_stl', stages.export_stl, note);
  const filtered = rows;
  if (options.out) {
    const outPath = path.resolve(options.out);
    fs.mkdirSync(path.dirname(outPath), {recursive: true});
    fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  }
  if (options.csv) {
    const header = ['source', 'run', 'kernel', 'workload_group', 'workload_id', 'row', 'samples', 'p50_ms', 'p95_ms', 'max_ms', 'note'];
    const lines = [header.join(',')];
    for (const row of filtered) lines.push(header.map(key => csvCell(row[key])).join(','));
    const csvPath = path.resolve(options.csv);
    fs.mkdirSync(path.dirname(csvPath), {recursive: true});
    fs.writeFileSync(csvPath, `${lines.join('\n')}\n`);
  }
  const summary = {
    schema: manifest.schema,
    command: `cargo ${args.join(' ')}`,
    recorded_at: report.recorded_at ?? null,
    revision: report.revision ?? null,
    platform: report.platform ?? null,
    aggregate_rows: filtered.length,
    out: options.out ? path.resolve(options.out) : null,
    csv: options.csv ? path.resolve(options.csv) : null,
    note: 'native_benchmark emits aggregate 5-sample statistics, not per-iteration raw samples'
  };
  console.log(JSON.stringify(summary, null, 2));
}

function parseArgs(argv) {
  const command = argv[0] ?? 'validate';
  const options = {};
  for (let i = 1; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--out' || arg === '--csv') {
      const value = argv[++i];
      if (!value) fail(`${arg} requires a path`);
      options[arg.slice(2)] = value;
    } else {
      fail(`unknown argument: ${arg}`);
    }
  }
  return {command, options};
}

const {command, options} = parseArgs(process.argv.slice(2));
if (command === 'validate') {
  validate();
} else if (command === 'run') {
  runBenchmark(options);
} else {
  fail(`unknown command ${command}; expected validate or run`);
}
