import { fileURLToPath } from "node:url";
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const fixtures = JSON.parse(fs.readFileSync(path.join(root, "fixtures/assistant-transport/cases.json"), "utf8"));
const recorded = JSON.parse(fs.readFileSync(path.join(root, "fixtures/assistant-transport/recorded-responses.json"), "utf8"));
const report = JSON.parse(fs.readFileSync(path.join(root, "fixtures/assistant-transport/benchmark-report.json"), "utf8"));

test("fixtures cover the transport matrix without private data", () => {
  const names = fixtures.cases.map((c) => c.name);
  for (const required of [
    "short_text", "image_only_reference", "repeated_captures", "before_after_comparison",
    "large_native_graph", "mesh_edit", "long_history", "sixteen_rounds",
  ]) {
    assert.ok(names.includes(required), `missing fixture ${required}`);
  }
  assert.match(fixtures.note, /No private CAD data/i);
  assert.ok(fixtures.model_settings.pinned);
  assert.equal(fixtures.cases.find((c) => c.name === "sixteen_rounds").rounds.length, 16);
  assert.ok(recorded.responses.length >= 2);
  assert.ok(recorded.responses.every((r) => typeof r.sse === "string"));
});

test("benchmark criteria: repeated captures save >=60% and every outgoing body fits 1 MiB", () => {
  const repeated = report.results.find((r) => r.name === "repeated_captures");
  const unique = report.results.find((r) => r.name === "unique_captures");
  assert.ok(repeated.bytes.savings_incremental_vs_compaction_pct >= 60, "repeated-capture target missed");
  assert.ok(unique, "unique-image workload must be reported separately");
  assert.equal(report.capabilities.max_body_bytes, 1048576);
  assert.equal(report.capabilities.max_chunk_bytes, 768 * 1024);
  for (const result of report.results) {
    assert.ok(result.max_body_bytes.incremental <= report.capabilities.max_body_bytes, `${result.name} exceeds negotiated body limit`);
    assert.ok(result.within_negotiated_limits, `${result.name} exceeds negotiated limits`);
  }
  assert.equal(report.results.find((r) => r.name === "short_text").request_counts.compaction, 1);
  assert.equal(report.results.find((r) => r.name === "short_text").small_text_extra_requests, 0);
});
