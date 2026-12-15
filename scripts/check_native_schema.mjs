#!/usr/bin/env node
// B08 / M01 schema, capability, tool-description and fixture-pair drift check.
// The native Rust registry is the single source of truth for the JSON schema,
// capabilities, operation descriptions and tools; generated artifacts and
// valid/invalid fixture pairs must stay in parity with it.
import {spawnSync} from 'node:child_process';
import {readFile,readdir} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const run = spawnSync('cargo', ['run', '--quiet', '--locked', '-p', 'cadpad-core', '--example', 'native_schema'], {
  cwd: root,
  encoding: 'utf8',
  maxBuffer: 64 * 1024 * 1024,
});
if (run.status !== 0) {
  console.error(run.stderr || 'native_schema example failed');
  process.exit(1);
}
const {schema, capabilities} = JSON.parse(run.stdout);
const toolRun = spawnSync('cargo', ['run', '--quiet', '--locked', '-p', 'cadpad-core', '--example', 'tool_schema'], {
  cwd: root,
  encoding: 'utf8',
  maxBuffer: 64 * 1024 * 1024,
});
if (toolRun.status !== 0) {
  console.error(toolRun.stderr || 'tool_schema example failed');
  process.exit(1);
}
const failures = [];
const check = (condition, message) => {
  if (!condition) failures.push(message);
};

// ---- generated schema + capabilities parity -------------------------------
check(typeof schema === 'object' && schema.$defs?.part, 'schema must describe the native part record');
check(schema?.$defs?.path?.oneOf?.length >= 7, 'path schema must keep the legacy and tagged path variants');
check(schema?.$defs?.profile?.oneOf?.length >= 6, 'profile schema must include polygon, bezier, bspline, rectangle, circle and slot');
for (const def of [
  'annotation', 'asset', 'constraint', 'expression', 'frame', 'generator', 'joint', 'mate',
  'material', 'measurement', 'mount', 'occurrence', 'output', 'parameter', 'part', 'path',
  'profile', 'reference', 'sketch_constraint',
]) {
  check(schema?.$defs?.[def] !== undefined, `missing schema definition ${def}`);
}
for (const property of ['generators', 'measurements', 'parts', 'occurrences', 'outputs']) {
  check(schema?.properties?.[property] !== undefined, `missing top-level document property ${property}`);
}
for (const property of ['link', 'parameter_overrides']) {
  check(schema?.$defs?.part?.properties?.[property] !== undefined, `missing part.${property}`);
}
check(schema?.$defs?.occurrence?.properties?.placements !== undefined, 'missing occurrence.placements');
check(schema?.$defs?.reference?.properties?.slot?.enum?.length === 7, 'reference.slot must expose all typed slots');

const pathKinds = new Set((schema.$defs.path.oneOf ?? [])
  .map(variant => variant?.properties?.kind?.const)
  .filter(Boolean));
for (const kind of ['polyline', 'line', 'arc', 'circle', 'helix', 'composite']) {
  check(pathKinds.has(kind), `path schema missing tagged variant ${kind}`);
}
const profileKinds = new Set((schema.$defs.profile.oneOf ?? [])
  .map(variant => variant?.properties?.kind?.const)
  .filter(Boolean));
for (const kind of ['polygon', 'bezier', 'bspline', 'rectangle', 'circle', 'slot']) {
  check(profileKinds.has(kind), `profile schema missing variant ${kind}`);
}
const featureKinds = new Set((schema.$defs.part.properties.features.items.oneOf ?? [])
  .map(variant => variant?.properties?.kind?.const)
  .filter(Boolean));
const operationKinds = (capabilities.operations ?? []).map(operation => operation.kind);
check(operationKinds.length === new Set(operationKinds).size, 'capabilities.operations has duplicate kinds');
for (const kind of operationKinds) {
  check(featureKinds.has(kind), `part.features schema missing operation variant ${kind}`);
}
check(featureKinds.has('generator'), 'part.features schema missing generator variant');
check(featureKinds.size === operationKinds.length + 1, 'part.features schema and capabilities operations differ');
check(capabilities?.protocol === 'cadpad-native-1', 'missing native protocol version');
for (const key of ['document', 'operation', 'generator_api', 'worker_protocol', 'plan', 'kernel', 'runtime']) {
  check(capabilities?.versions?.[key] !== undefined, `missing versions.${key}`);
}
for (const operation of capabilities?.operations ?? []) {
  check(typeof operation.kind === 'string', 'operation missing kind');
  check(Number.isInteger(operation.version) && operation.version >= 1, `operation ${operation.kind} missing version`);
  check(typeof operation.description === 'string' && operation.description.length > 0, `operation ${operation.kind} missing description`);
  check(Array.isArray(operation.operations), `operation ${operation.kind} missing operations list`);
  check(Array.isArray(operation.roles), `operation ${operation.kind} missing roles list`);
  check(Array.isArray(operation.params), `operation ${operation.kind} missing typed params`);
  for (const param of operation.params ?? []) {
    check(typeof param.name === 'string' && param.name.length > 0, `operation ${operation.kind} param missing name`);
    check(typeof param.type === 'string' && param.type.length > 0, `operation ${operation.kind} param ${param.name} missing type`);
    check(typeof param.description === 'string' && param.description.length > 0, `operation ${operation.kind} param ${param.name} missing description`);
  }
  check(operation.policy?.execution && operation.policy?.mutation, `operation ${operation.kind} missing policy`);
  check(Array.isArray(operation.examples) && operation.examples.length > 0, `operation ${operation.kind} missing examples`);
  const example = operation.examples?.[0]?.params ?? {};
  for (const param of operation.params ?? []) {
    if (param.required) {
      check(Object.hasOwn(example, param.name), `operation ${operation.kind} example missing required ${param.name}`);
    }
  }
}
for (const key of ['native_documents_never_execute_python', 'generated_logic', 'generated_geometry', 'export', 'approval']) {
  check(capabilities?.execution_policy?.[key] !== undefined, `missing execution_policy.${key}`);
}
for (const key of [
  'document_bytes', 'parts', 'features_per_part', 'occurrences', 'parameters',
  'expression_bytes', 'expression_list_values', 'expression_count', 'generator_source_bytes',
  'generator_steps', 'generator_generated_features', 'worker_metadata_bytes',
]) {
  check(capabilities?.limits?.[key] !== undefined, `missing limits.${key}`);
}
check(capabilities?.generators?.api_version !== undefined, 'missing generators.api_version');
check(capabilities?.generators?.limits !== undefined, 'missing generators.limits');
for (const key of ['operations', 'entry_point', 'helpers', 'return_contract', 'storage', 'runtime', 'supported_syntax', 'omitted_capabilities']) {
  check(capabilities?.generators?.[key] !== undefined, `missing generators.${key}`);
}
check(Array.isArray(capabilities?.generator_examples?.examples) && capabilities.generator_examples.examples.length > 0,
  'missing generator_examples.examples');
check(capabilities?.generator_examples?.api_version === capabilities?.generators?.api_version,
  'generator_examples.api_version differs from generators.api_version');
const generatorKinds = (capabilities?.generators?.operations ?? []).map(operation => operation.kind);
check(JSON.stringify(generatorKinds) === JSON.stringify(operationKinds),
  'capabilities.generators.operations differ from capabilities.operations');
for (const key of ['reference_slots', 'multi_body', 'runtime', 'storage', 'thread_standards', 'sketch_constraint_evaluator']) {
  check(capabilities?.[key] !== undefined, `missing capabilities.${key}`);
}
check(JSON.stringify(capabilities?.reference_slots?.slots) === JSON.stringify(['body', 'tool', 'profile', 'path', 'frame', 'measurement', 'output']),
  'reference_slots.slots differ from schema reference.slot enum');
check(JSON.stringify([...new Set(schema.$defs.reference.properties.slot.enum)]) === JSON.stringify(capabilities?.reference_slots?.slots),
  'reference.slot enum and capabilities.reference_slots.slots differ');
check(capabilities?.multi_body?.result_selection !== undefined, 'missing multi_body.result_selection');
check(capabilities?.thread_standards?.compliance_claims === false, 'thread_standards must not claim compliance');
check(capabilities?.sketch_constraint_evaluator?.geometry_operations_may_run_solver === false,
  'sketch constraint evaluator must stay separate from geometry');

// ---- tool descriptions + locked catalog drift -----------------------------
const toolSchema = JSON.parse(toolRun.stdout);
const toolFixturePath = path.join(root, 'crates/core/tests/fixtures/tool-schema-v1.json');
const toolFixtureText = await readFile(toolFixturePath, 'utf8').catch(() => null);
check(toolFixtureText === toolRun.stdout, 'tool-schema-v1.json is stale; run npm run native:types');
check(toolSchema?.protocol_version === 1, 'tool schema protocol_version must be 1');
check(Array.isArray(toolSchema?.tools) && toolSchema.tools.length > 0, 'tool catalog is empty');
const tools = new Map((toolSchema?.tools ?? []).map(tool => [tool.name, tool]));
for (const tool of tools.values()) {
  check(typeof tool.name === 'string' && tool.name.length > 0, 'tool missing name');
  check(typeof tool.description === 'string' && tool.description.length > 0, `tool ${tool.name} missing description`);
  check(tool.input_schema?.additionalProperties === false, `tool ${tool.name} input_schema must set additionalProperties false`);
}
for (const name of [
  'native_schema', 'get_native_document', 'native_graph', 'edit_native', 'create_native_model',
  'open_native_model', 'inspect', 'get_selection', 'capture_views', 'check_interference',
]) {
  const tool = tools.get(name);
  check(tool !== undefined, `tool catalog missing ${name}`);
  if (!tool) continue;
  check(tool.execution_policy?.version === 2, `tool ${name} missing v2 execution_policy`);
  check(tool.limits !== undefined, `tool ${name} missing limits`);
  check(Array.isArray(tool.examples) && tool.examples.length > 0, `tool ${name} missing examples`);
}

// ---- generated TypeScript drift --------------------------------------------
const typesCheck = spawnSync(process.execPath, [path.join(root, 'scripts/generate_native_types.mjs'), '--check'], {
  cwd: root,
  encoding: 'utf8',
  maxBuffer: 64 * 1024 * 1024,
});
if (typesCheck.status !== 0) {
  failures.push(typesCheck.stderr.trim() || 'native-document.generated.ts is stale; run npm run native:types');
}

// ---- valid/invalid fixture pairs for every new variant ---------------------
const fixtureRoot = path.join(root, 'fixtures/procedural/schema');
const fixtureFiles = await readdir(fixtureRoot).catch(() => []);
const fixtures = new Set(fixtureFiles.filter(file => file.endsWith('.cadpad')).map(file => file.slice(0, -'.cadpad'.length)));
for (const name of fixtures) {
  check(name.startsWith('valid_') || name.startsWith('invalid_'), `schema fixture ${name} must start with valid_ or invalid_`);
}
const requiredPairs = new Map([
  // Operation kinds and parameter variants added by the procedural schema.
  ['operation:thread', ['valid_thread', 'invalid_thread_missing_depth']],
  ['operation:thread internal multi-start', ['valid_thread_internal_multistart', 'invalid_thread_handedness']],
  ['operation:pattern circular', ['valid_pattern', 'invalid_pattern_kind']],
  ['operation:pattern linear', ['valid_pattern_linear', 'invalid_pattern_linear_unknown_param']],
  ['operation:pattern path', ['valid_pattern_path', 'invalid_pattern_path_unknown_param']],
  ['operation:transform', ['valid_transform', 'invalid_transform_unknown_param']],
  ['operation:transform mirror', ['valid_transform', 'invalid_transform_mirror']],
  ['operation:sweep frame/twist', ['valid_sweep_radial_twist', 'invalid_sweep_frame']],
  ['operation:loft sections', ['valid_loft_sections', 'invalid_loft_alignment']],
  // Generator feature, managed sources and input bindings.
  ['generator:managed', ['valid_generator', 'invalid_generator_inline']],
  ['generator:path', ['valid_generator', 'invalid_generator_path']],
  ['generator:url', ['valid_generator', 'invalid_generator_url']],
  ['generator:value binding', ['valid_generator_value', 'invalid_generator_value_object']],
  ['generator:measurement binding', ['valid_generator_measurement', 'invalid_generator_measurement_undeclared']],
  // Tagged paths.
  ['path:legacy', ['valid_path_legacy', 'invalid_path_legacy']],
  ['path:polyline', ['valid_path_polyline', 'invalid_path_polyline']],
  ['path:line', ['valid_path_line', 'invalid_path_line']],
  ['path:arc', ['valid_path_arc', 'invalid_path_missing_radius']],
  ['path:circle', ['valid_path_circle', 'invalid_path_circle']],
  ['path:helix', ['valid_path_helix', 'invalid_path_helix']],
  ['path:composite', ['valid_path_composite', 'invalid_path_composite']],
  // Profiles and nested holes.
  ['profile:polygon', ['valid_profile_polygon', 'invalid_profile_polygon']],
  ['profile:rectangle', ['valid_profile_rectangle', 'invalid_profile_rectangle']],
  ['profile:circle', ['valid_profile_circle', 'invalid_profile_circle']],
  ['profile:slot', ['valid_profile_slot', 'invalid_profile_slot']],
  ['profile:bezier', ['valid_profile_bezier', 'invalid_profile_bezier']],
  ['profile:bspline', ['valid_profile_bspline', 'invalid_profile_bspline']],
  ['profile:holes', ['valid_profile_holes', 'invalid_profile_holes']],
  // Typed references, measurements, links, overrides and placements.
  ['reference:slot', ['valid_reference_slot', 'invalid_reference_slot']],
  ['measurement:declared', ['valid_measurement', 'invalid_measurement_role']],
  ['part:link', ['valid_part_link', 'invalid_part_link_features']],
  ['part:parameter_overrides', ['valid_parameter_overrides', 'invalid_parameter_override_unknown']],
  ['occurrence:placements', ['valid_placements', 'invalid_placements_unlinked']],
  // Existing rejection pairs (unknown field and future version).
  ['document:unknown_field', ['valid_path_line', 'invalid_unknown_field']],
  ['document:future_version', ['valid_path_line', 'invalid_version']],
]);
for (const [variant, [valid, invalid]] of requiredPairs) {
  for (const fixture of [valid, invalid]) {
    check(fixtures.has(fixture), `missing fixture ${fixture}.cadpad for ${variant}`);
  }
  check(valid.startsWith('valid_'), `pair ${variant} valid fixture must be valid_*`);
  check(invalid.startsWith('invalid_'), `pair ${variant} invalid fixture must be invalid_*`);
}
for (const fixture of fixtures) {
  if (!fixture.startsWith('invalid_')) continue;
  const value = JSON.parse(await readFile(path.join(fixtureRoot, `${fixture}.cadpad`), 'utf8'));
  check(value !== null && typeof value === 'object', `invalid fixture ${fixture} must be a JSON document`);
}

if (failures.length) {
  console.error('Native schema check failed:\n' + failures.map(item => `- ${item}`).join('\n'));
  process.exit(1);
}
console.log(JSON.stringify({
  protocol: capabilities.protocol,
  document_version: capabilities.versions.document,
  operation_version: capabilities.versions.operation,
  operations: capabilities.operations.length,
  generator_api: capabilities.generators.api_version,
  tools: tools.size,
  fixtures: fixtures.size,
  fixture_pairs: requiredPairs.size,
  status: 'ok',
}, null, 2));
