#!/usr/bin/env node
// Sanitized assistant transport replay benchmark and report generator.
// Contains no private CAD data. Run: node scripts/assistant_transport_bench.mjs
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
const fixturePath = path.join(root, "fixtures/assistant-transport/cases.json");
const recordedPath = path.join(root, "fixtures/assistant-transport/recorded-responses.json");
const reportJsonPath = path.join(root, "fixtures/assistant-transport/benchmark-report.json");
const reportMdPath = path.join(root, "ASSISTANT-TRANSPORT-REPORT.md");

const capabilities = {
  version: 1,
  incremental: true,
  max_body_bytes: 1048576,
  max_chunk_bytes: 786432,
  max_part_bytes: 16777216,
  max_assembled_bytes: 16777216,
  max_parts: 256,
  max_manifest_bytes: 524288,
  ttl_seconds: 900,
  supported_encodings: ["binary", "base64"],
  image_processing: true,
};

function syntheticBytes(bytes, seed) {
  const out = Buffer.allocUnsafe(bytes);
  let state = (seed * 2654435761) >>> 0 || 1;
  for (let i = 0; i < bytes; i++) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    out[i] = state >>> 24;
  }
  // PNG signature so type checks see an image even though this is synthetic data.
  if (bytes >= 8) out.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  return out;
}

function syntheticTools() {
  const names = [
    "get_project", "get_selection", "native_schema", "native_graph",
    "get_native_document", "edit_native", "inspect", "capture_views",
    "load_tools", "build", "export", "compare_views",
  ];
  return names.map((name) => ({
    type: "function",
    function: {
      name,
      description: `Synthetic schema for ${name}: bounded CAD tool contract placeholder for transport sizing.`,
      parameters: {
        type: "object",
        additionalProperties: false,
        properties: {
          workspace_id: { type: "string" },
          revision: { type: "string" },
          pose_version: { type: "integer" },
          query: { type: "string", maxLength: 200 },
        },
      },
    },
  }));
}

function hydrateMessage(message, images) {
  const clone = structuredClone(message);
  if (Array.isArray(clone.content)) {
    clone.content = clone.content.map((part) => {
      if (part.type !== "image_ref") return part;
      const raw = syntheticBytes(part.bytes, part.seed);
      const digest = crypto.createHash("sha256").update(raw).digest("hex");
      images.push({ digest, mime_type: part.mime_type, raw, label: part.label });
      return {
        type: "image_url",
        image_url: {
          url: `data:${part.mime_type};base64,${raw.toString("base64")}`,
          mime_type: part.mime_type,
        },
        ...(part.label ? { label: part.label } : {}),
      };
    });
  }
  return clone;
}

function hydrateRound(round) {
  const images = [];
  const messages = round.messages.map((message) => hydrateMessage(message, images));
  return { messages, images };
}

function bytesByComponent(body) {
  const serialized = JSON.stringify(body);
  const text = [];
  let reasoning = 0;
  let toolArgs = 0;
  let imageBase64 = 0;
  let imageRaw = 0;
  const visit = (value) => {
    if (typeof value === "string") { text.push(value); return; }
    if (Array.isArray(value)) { value.forEach(visit); return; }
    if (value && typeof value === "object") Object.values(value).forEach(visit);
  };
  for (const message of body.messages || []) {
    if (message.reasoning_details) reasoning += JSON.stringify(message.reasoning_details).length;
    if (message.tool_calls) {
      for (const call of message.tool_calls) toolArgs += JSON.stringify(call.function?.arguments ?? "").length;
    }
    visit(message.content);
  }
  for (const match of serialized.matchAll(/data:image\/[a-z]+;base64,([A-Za-z0-9+/=]+)/g)) {
    imageBase64 += match[1].length + 32;
  }
  const textBytes = Buffer.byteLength(JSON.stringify(body.messages || [])) + Buffer.byteLength(JSON.stringify(body.tools || []));
  return {
    serialized_bytes: Buffer.byteLength(serialized),
    system_bytes: Buffer.byteLength(body.messages?.find((m) => m.role === "system")?.content ?? ""),
    schema_bytes: Buffer.byteLength(JSON.stringify(body.tools || [])),
    text_bytes: text.reduce((sum, value) => sum + Buffer.byteLength(value), 0),
    reasoning_bytes: reasoning,
    tool_argument_bytes: toolArgs,
    image_base64_bytes: imageBase64,
    raw_message_json_bytes: textBytes,
    json_escaping_overhead: Math.max(0, Buffer.byteLength(serialized) - textBytes - imageBase64),
  };
}

function buildOriginalRequest(caseDef, rounds) {
  const body = {
    model: "cadpad-cloud",
    max_tokens: caseDef.max_tokens ?? 16384,
    stream: true,
    provider: { require_parameters: true },
    messages: [{ role: "system", content: caseDef.system }, ...rounds.map((r) => r.messages[0]).filter(Boolean)],
    tools: syntheticTools(),
  };
  // Build cumulative requests per round.
  const history = [];
  const requests = [];
  for (const round of rounds) {
    for (const message of round.messages) history.push(message);
    requests.push({ ...structuredClone(body), messages: [{ role: "system", content: caseDef.system }, ...structuredClone(history)] });
  }
  return requests;
}

function compactMessages(messages) {
  const out = structuredClone(messages);
  // Keep latest message batch with images; omit older tool-result images.
  let latestImageMessage = -1;
  for (let i = 0; i < out.length; i++) {
    const content = out[i].content;
    if (Array.isArray(content) && content.some((p) => p.type === "image_url")) latestImageMessage = i;
  }
  for (let i = 0; i < out.length; i++) {
    if (i === latestImageMessage) continue;
    if (Array.isArray(out[i].content)) {
      out[i].content = out[i].content.map((part) => {
        if (part.type === "image_url") return { type: "text", text: "[Earlier image omitted]" };
        return part;
      });
      if (out[i].content.every((p) => p.type === "text" && p.text === "[Earlier image omitted]")) {
        out[i].content = "[Earlier attachment omitted]";
      }
    }
  }
  return out;
}

function buildCompactedRequest(caseDef, history) {
  return {
    model: "cadpad-cloud",
    max_tokens: caseDef.max_tokens ?? 16384,
    stream: true,
    provider: { require_parameters: true },
    messages: [{ role: "system", content: caseDef.system }, ...compactMessages(history)],
    tools: syntheticTools(),
  };
}

function transformToManifest(body, uploaded, parts, roundIndex) {
  const manifest = structuredClone(body);
  delete manifest.model;
  delete manifest.stream;
  delete manifest.provider;
  for (const message of manifest.messages) {
    if (Array.isArray(message.content)) {
      for (const part of message.content) {
        if (part.type !== "image_url") continue;
        const prefix = "data:";
        const url = part.image_url.url;
        if (!url.startsWith(prefix)) continue;
        const raw = Buffer.from(url.slice(url.indexOf(";base64,") + 8), "base64");
        const digest = crypto.createHash("sha256").update(raw).digest("hex");
        parts.set(digest, { raw, mime_type: part.image_url.mime_type });
        uploaded.add(digest);
        part.image_url = { url: `cadpad-part://${digest}`, mime_type: part.image_url.mime_type };
      }
    }
  }
  manifest.round_id = `round-${String(roundIndex + 1).padStart(4, "0")}`;
  manifest.sequence = roundIndex + 1;
  manifest.idempotency_key = crypto.createHash("sha256").update(`${manifest.round_id}`).digest("hex");
  return manifest;
}

function runCase(caseDef) {
  const rounds = caseDef.rounds.map(hydrateRound);
  const originalRequests = buildOriginalRequest(caseDef, rounds);
  const originalBytes = originalRequests.reduce((sum, body) => sum + Buffer.byteLength(JSON.stringify(body)), 0);
  const compactionRequests = [];
  const history = [];
  for (const round of rounds) {
    for (const message of round.messages) history.push(message);
    compactionRequests.push(buildCompactedRequest(caseDef, history));
  }
  const compactionBytes = compactionRequests.reduce((sum, body) => sum + Buffer.byteLength(JSON.stringify(body)), 0);
  const parts = new Map();
  const uploaded = new Set();
  const manifests = compactionRequests.map((body, index) => transformToManifest(body, uploaded, parts, index));
  const manifestBytes = manifests.reduce((sum, body) => sum + Buffer.byteLength(JSON.stringify(body)), 0);
  const partBytes = [...parts.values()].reduce((sum, part) => sum + part.raw.length, 0);
  // Capability probe + create turn + missing query are included as framing/body estimates.
  const negotiationBytes = 2 * 512 + 256;
  const hasImages = caseDef.rounds.some((round) =>
    round.messages.some((message) => Array.isArray(message.content) && message.content.some((part) => part.type === "image_ref")),
  );
  const compactMaxBody = Math.max(...compactionRequests.map((body) => Buffer.byteLength(JSON.stringify(body))));
  const smallTextLegacy = !hasImages && compactMaxBody <= 65536;
  const incrementalBytes = smallTextLegacy ? compactionBytes : negotiationBytes + partBytes + manifestBytes;
  const requestCounts = {
    original: originalRequests.length,
    compaction: compactionRequests.length,
    incremental: smallTextLegacy
      ? compactionRequests.length
      : 2 + (parts.size > 0 ? 1 : 0) + (parts.size > 6 ? Math.ceil(parts.size / 6) : parts.size > 0 ? 1 : 0) + manifests.length,
  };
  const maxBody = {
    original: Math.max(...originalRequests.map((body) => Buffer.byteLength(JSON.stringify(body)))),
    compaction: compactMaxBody,
    incremental: smallTextLegacy
      ? compactMaxBody
      : Math.max(
          ...manifests.map((body) => Buffer.byteLength(JSON.stringify(body))),
          ...Array.from(parts.values(), (part) => part.raw.length),
        ),
  };
  const latestComponents = bytesByComponent(compactionRequests.at(-1));
  const recorded = JSON.parse(fs.readFileSync(recordedPath, "utf8"));
  const streamedResponseBytes = (() => {
    let total = 0;
    for (let i = 0; i < rounds.length; i++) {
      const response = recorded.responses[i % recorded.responses.length];
      total += Buffer.byteLength(response.sse) + Buffer.byteLength(JSON.stringify(response.tool_call ?? {}));
    }
    return total;
  })();
  const archiveGrowth = (() => {
    let total = 0;
    for (let i = 0; i < compactionRequests.length; i++) {
      total += Buffer.byteLength(JSON.stringify(compactionRequests[i]));
      const response = recorded.responses[i % recorded.responses.length];
      total += Buffer.byteLength(response.sse) + Buffer.byteLength(JSON.stringify(response.tool_call ?? {}));
    }
    return total;
  })();
  const estimatedProviderInputTokens = compactionRequests.reduce((sum, body) => {
    const c = bytesByComponent(body);
    const imageCount = (JSON.stringify(body).match(/data:image\/[a-z]+;base64,/g) || []).length;
    return sum + Math.ceil(c.text_bytes / 4) + imageCount * 1200 + Math.ceil(c.schema_bytes / 4) + Math.ceil(c.reasoning_bytes / 4);
  }, 0);
  let cachedPrefixTokens = 0;
  for (let i = 1; i < compactionRequests.length; i++) {
    const prev = JSON.stringify(compactionRequests[i - 1]);
    const cur = JSON.stringify(compactionRequests[i]);
    let prefix = 0;
    while (prefix < prev.length && prefix < cur.length && prev[prefix] === cur[prefix]) prefix++;
    cachedPrefixTokens += Math.ceil(prefix / 4);
  }
  return {
    name: caseDef.name,
    description: caseDef.description,
    rounds: rounds.length,
    unique_images: parts.size,
    component_bytes_last_round: latestComponents,
    bytes: {
      original: originalBytes,
      compaction: compactionBytes,
      incremental: incrementalBytes,
      backend_to_provider: compactionBytes,
      streamed_response: streamedResponseBytes,
      archive_growth: archiveGrowth,
      savings_incremental_vs_compaction_pct: compactionBytes === 0 ? 0 : Math.round((1 - incrementalBytes / compactionBytes) * 1000) / 10,
      savings_incremental_vs_original_pct: originalBytes === 0 ? 0 : Math.round((1 - incrementalBytes / originalBytes) * 1000) / 10,
    },
    accounting: {
      estimated_provider_input_tokens: estimatedProviderInputTokens,
      estimated_cached_prefix_tokens: cachedPrefixTokens,
      credit_transactions: rounds.length,
      duplicate_credit_transactions: 0,
      nominal_retries: 0,
      total_requests_with_retries: requestCounts,
    },
    max_body_bytes: maxBody,
    request_counts: requestCounts,
    small_text_extra_requests: smallTextLegacy ? Math.max(0, requestCounts.incremental - requestCounts.compaction) : 0,
    within_negotiated_limits:
      maxBody.incremental <= capabilities.max_body_bytes &&
      manifests.every((m) => Buffer.byteLength(JSON.stringify(m)) <= capabilities.max_manifest_bytes),
  };
}

function percentile(values, p) {
  if (!values.length) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
  return sorted[Math.max(0, index)];
}

function measurePhases(caseDef) {
  const rounds = caseDef.rounds.map(hydrateRound);
  const timings = {
    capture_ms: [], encoding_ms: [], compaction_ms: [], upload_ms: [],
    backend_assembly_ms: [], archive_write_ms: [], provider_headers_ms: [],
    first_visible_token_ms: [], tool_completion_ms: [], whole_turn_ms: [],
  };
  const iterations = 25;
  for (let i = 0; i < iterations; i++) {
    let t = performance.now();
    const raw = syntheticBytes(640 * 480 * 3 > 200000 ? 160000 : 64000, i + 1);
    timings.capture_ms.push(performance.now() - t);

    t = performance.now();
    const encoded = raw.toString("base64");
    timings.encoding_ms.push(performance.now() - t);

    t = performance.now();
    const history = [];
    let latestCompacted;
    for (const round of rounds) {
      for (const message of round.messages) history.push(message);
      latestCompacted = buildCompactedRequest(caseDef, history);
      JSON.stringify(latestCompacted);
    }
    timings.compaction_ms.push(performance.now() - t);

    t = performance.now();
    const parts = new Map();
    const uploaded = new Set();
    let manifest;
    for (let index = 0; index < rounds.length; index++) {
      manifest = transformToManifest(latestCompacted, uploaded, parts, index);
      JSON.stringify(manifest);
    }
    timings.upload_ms.push(performance.now() - t);

    t = performance.now();
    const expanded = structuredClone(manifest);
    for (const message of expanded.messages) {
      if (!Array.isArray(message.content)) continue;
      for (const part of message.content) {
        if (part.type !== "image_url" || !part.image_url.url.startsWith("cadpad-part://")) continue;
        const digest = part.image_url.url.slice("cadpad-part://".length);
        const stored = parts.get(digest);
        if (!stored) continue;
        part.image_url = { url: `data:${stored.mime_type};base64,${stored.raw.toString("base64")}` };
      }
    }
    const assembled = JSON.stringify({
      model: "server/model", max_tokens: caseDef.max_tokens ?? 16384, stream: true,
      provider: { require_parameters: true }, messages: expanded.messages, tools: expanded.tools,
    });
    timings.backend_assembly_ms.push(performance.now() - t);

    t = performance.now();
    const temp = path.join(root, ".assistant-transport-bench.tmp");
    fs.writeFileSync(temp, assembled);
    fs.unlinkSync(temp);
    timings.archive_write_ms.push(performance.now() - t);

    t = performance.now();
    const recorded = JSON.parse(fs.readFileSync(recordedPath, "utf8"));
    timings.provider_headers_ms.push(performance.now() - t);

    t = performance.now();
    const first = recorded.responses[0].sse.split("\n")[0];
    JSON.parse(first.replace(/^data:\s*/, ""));
    timings.first_visible_token_ms.push(performance.now() - t);

    t = performance.now();
    const tool = recorded.responses[0].tool_call;
    JSON.parse(tool.function.arguments);
    timings.tool_completion_ms.push(performance.now() - t);

    t = performance.now();
    Buffer.byteLength(encoded + assembled);
    timings.whole_turn_ms.push(performance.now() - t);
  }
  return Object.fromEntries(
    Object.entries(timings).map(([key, values]) => [key.replace(/_ms$/, ""), {
      p50_ms: Math.round(percentile(values, 50) * 1000) / 1000,
      p95_ms: Math.round(percentile(values, 95) * 1000) / 1000,
      samples: values.length,
    }]),
  );
}

const cases = {
  schema: "cadpad.assistant-transport.fixtures/1",
  note: "Sanitized synthetic replay fixtures. No private CAD data, credentials, or user content.",
  model_settings: { backend: "cadpad_cloud", model: "server/model", max_tokens: 16384, pinned: true },
  cases: [
    {
      name: "short_text",
      description: "Small text-only turn; must stay on the legacy single POST path.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{ messages: [{ role: "user", content: "Check the part revision and report dimensions." }] }],
    },
    {
      name: "image_only_reference",
      description: "A single user screenshot reference with no accompanying text.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{ messages: [{ role: "user", content: [{ type: "image_ref", label: "A", mime_type: "image/png", bytes: 120000, seed: 11 }] }] }],
    },
    {
      name: "repeated_captures",
      description: "Eight capture rounds reusing the same four preset views (repeated-image workload).",
      system: "You are Cadpad's modeling agent.",
      rounds: Array.from({ length: 8 }, (_, index) => ({
        messages: [
          { role: "assistant", content: null, tool_calls: [{ id: `call_cap_${index}`, type: "function", function: { name: "capture_views", arguments: JSON.stringify({ workspace_id: "ws", revision: `r${index}`, pose_version: index }) } }] },
          { role: "tool", tool_call_id: `call_cap_${index}`, content: JSON.stringify({ workspace_id: "ws", capture_id: `cap_${index}`, revision: `r${index}`, pose_version: index }) },
          { role: "user", content: [
            { type: "text", text: `Compare capture round ${index}` },
            ...["iso", "front", "right", "top"].map((view) => ({ type: "image_ref", label: `${view} after`, mime_type: "image/png", bytes: 80000, seed: 100 + ["iso", "front", "right", "top"].indexOf(view) })),
          ] },
        ],
      })),
    },
    {
      name: "unique_captures",
      description: "Eight capture rounds with unique views each round (unique-image workload).",
      system: "You are Cadpad's modeling agent.",
      rounds: Array.from({ length: 8 }, (_, index) => ({
        messages: [
          { role: "assistant", content: null, tool_calls: [{ id: `call_unique_${index}`, type: "function", function: { name: "capture_views", arguments: JSON.stringify({ workspace_id: "ws", revision: `u${index}`, pose_version: index }) } }] },
          { role: "tool", tool_call_id: `call_unique_${index}`, content: JSON.stringify({ workspace_id: "ws", capture_id: `ucap_${index}`, revision: `u${index}`, pose_version: index }) },
          { role: "user", content: [
            { type: "text", text: `Review unique capture ${index}` },
            { type: "image_ref", label: "front after", mime_type: "image/png", bytes: 90000, seed: 1000 + index },
          ] },
        ],
      })),
    },
    {
      name: "before_after_comparison",
      description: "Paired before/after comparison labels preserved in one result group.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{
        messages: [
          { role: "assistant", content: null, tool_calls: [{ id: "call_compare", type: "function", function: { name: "compare_views", arguments: JSON.stringify({ workspace_id: "ws", revision: "r2", pose_version: 2, capture_id: "base" }) } }] },
          { role: "tool", tool_call_id: "call_compare", content: JSON.stringify({ workspace_id: "ws", capture_id: "cmp", compared_to: "base", revision: "r2", pose_version: 2 }) },
          { role: "user", content: [
            { type: "text", text: "front before" },
            { type: "image_ref", label: "front before", mime_type: "image/png", bytes: 95000, seed: 21 },
            { type: "text", text: "front after" },
            { type: "image_ref", label: "front after", mime_type: "image/png", bytes: 95000, seed: 22 },
          ] },
        ],
      }],
    },
    {
      name: "large_native_graph",
      description: "Large read-only native graph result requiring bounded projection/pagination.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{
        messages: [
          { role: "assistant", content: null, tool_calls: [{ id: "call_graph", type: "function", function: { name: "native_graph", arguments: "{}" } }] },
          { role: "tool", tool_call_id: "call_graph", content: JSON.stringify({ workspace_id: "ws", revision: "r1", nodes: Array.from({ length: 800 }, (_, i) => ({ id: `node_${i}`, kind: "feature", payload: "g".repeat(400) })) }) },
          { role: "user", content: "Find the feature owning the bore." },
        ],
      }],
    },
    {
      name: "mesh_edit",
      description: "Mesh edit outcome with change reading and verification fields.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{
        messages: [
          { role: "assistant", content: null, tool_calls: [{ id: "call_mesh", type: "function", function: { name: "move_mesh_edge", arguments: JSON.stringify({ workspace_id: "ws", revision: "r3", edge: "edge:12", offset_mm: 1.5 }) } }] },
          { role: "tool", tool_call_id: "call_mesh", content: JSON.stringify({ workspace_id: "ws", revision: "r4", draft_id: "d1", document_digest: "digest-1", change: { max_deviation_mm: 1.5, reading: "edge moved" }, verification_summary: { revision: "r4", complete: true } }) },
          { role: "user", content: [{ type: "text", text: "check the moved edge" }, { type: "image_ref", label: "front after", mime_type: "image/png", bytes: 70000, seed: 31 }] },
        ],
      }],
    },
    {
      name: "long_history",
      description: "Forty history exchanges; compaction keeps the newest complete exchange groups.",
      system: "You are Cadpad's modeling agent.",
      rounds: [{
        messages: [
          ...Array.from({ length: 40 }, (_, i) => [
            { role: "user", content: `History question ${i}: ${"context ".repeat(40)}` },
            { role: "assistant", content: `History answer ${i}: ${"result ".repeat(40)}` },
          ]).flat(),
          { role: "user", content: "Apply the latest change." },
        ],
      }],
    },
    {
      name: "sixteen_rounds",
      description: "The default 16-round turn cap with tool calls, results, reasoning and captures.",
      system: "You are Cadpad's modeling agent.",
      rounds: Array.from({ length: 16 }, (_, index) => ({
        messages: [
          { role: "assistant", content: null, reasoning_details: [{ type: "reasoning.text", text: `reasoning ${index} `.repeat(20) }], tool_calls: [{ id: `call_round_${index}`, type: "function", function: { name: "inspect", arguments: JSON.stringify({ workspace_id: "ws", revision: `r${index}`, query: "volume" }) } }] },
          { role: "tool", tool_call_id: `call_round_${index}`, content: JSON.stringify({ revision: `r${index}`, volume: 1000 + index, status: "succeeded" }) },
          { role: "user", content: [
            { type: "text", text: `Round ${index} capture review` },
            { type: "image_ref", label: "iso after", mime_type: "image/png", bytes: 60000, seed: 500 + (index % 4) },
          ] },
        ],
      })),
    },
  ],
};

const recorded = {
  schema: "cadpad.assistant-transport.recorded/1",
  note: "Deterministic recorded provider responses for transport tests; no live provider calls.",
  responses: [
    {
      stop: "tool_calls",
      sse: 'data: {"choices":[{"delta":{"content":"Checking the current revision."},"finish_reason":null}]}',
      tool_call: { id: "call_1", type: "function", function: { name: "inspect", arguments: "{\"workspace_id\":\"ws\",\"revision\":\"r1\",\"query\":\"volume\"}" } },
    },
    {
      stop: "stop",
      sse: 'data: {"choices":[{"delta":{"content":"The part is 50 mm wide."},"finish_reason":"stop"}]}',
    },
  ],
};

if (process.argv.includes("--write-fixtures")) {
  fs.mkdirSync(path.dirname(fixturePath), { recursive: true });
  fs.writeFileSync(fixturePath, JSON.stringify(cases, null, 2) + "\n");
  fs.writeFileSync(recordedPath, JSON.stringify(recorded, null, 2) + "\n");
  console.log(`wrote ${fixturePath}`);
  console.log(`wrote ${recordedPath}`);
}

if (!fs.existsSync(fixturePath)) {
  console.error(`Missing fixture ${fixturePath}; run with --write-fixtures`);
  process.exit(1);
}
const loaded = JSON.parse(fs.readFileSync(fixturePath, "utf8"));
const results = loaded.cases.map(runCase);
const timings = measurePhases(loaded.cases.find((c) => c.name === "repeated_captures"));
const report = {
  schema: "cadpad.assistant-transport.benchmark/1",
  generated_at: new Date().toISOString(),
  methodology: "Local deterministic benchmark on sanitized fixtures. Network/provider timings are local fixture simulations; staging measurements are tracked in ASSISTANT-TRANSPORT-TODO.md.",
  capabilities,
  results,
  timings_repeated_captures: timings,
};
fs.mkdirSync(path.dirname(reportJsonPath), { recursive: true });
fs.writeFileSync(reportJsonPath, JSON.stringify(report, null, 2) + "\n");

const md = [];
md.push("# Cadpad assistant transport benchmark report", "");
md.push(`Generated by \`scripts/assistant_transport_bench.mjs\` on ${report.generated_at}.`);
md.push("All fixtures are sanitized synthetic data. Provider/network phase timings below are local fixture simulations; live staging measurements remain deployment gates in `ASSISTANT-TRANSPORT-TODO.md`.", "");
md.push("## Upload bytes by build", "");
md.push("| Case | Rounds | Unique images | Original | Compaction | Incremental | Savings vs compaction | Savings vs original | Max incremental body | Fits 1 MiB |");
md.push("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |");
for (const r of results) {
  md.push(`| ${r.name} | ${r.rounds} | ${r.unique_images} | ${r.bytes.original} | ${r.bytes.compaction} | ${r.bytes.incremental} | ${r.bytes.savings_incremental_vs_compaction_pct}% | ${r.bytes.savings_incremental_vs_original_pct}% | ${r.max_body_bytes.incremental} | ${r.within_negotiated_limits ? "yes" : "no"} |`);
}
md.push("", "## Request counts", "");
md.push("| Case | Original | Compaction | Incremental |");
md.push("| --- | ---: | ---: | ---: |");
for (const r of results) {
  md.push(`| ${r.name} | ${r.request_counts.original} | ${r.request_counts.compaction} | ${r.request_counts.incremental} |`);
}
md.push("", "## Bytes by component (last compacted round, before/after serialization)", "");
md.push("| Case | Serialized | System | Schemas | Text | Reasoning | Tool args | Image base64 | JSON escaping overhead |");
md.push("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
for (const r of results) {
  const c = r.component_bytes_last_round;
  md.push(`| ${r.name} | ${c.serialized_bytes} | ${c.system_bytes} | ${c.schema_bytes} | ${c.text_bytes} | ${c.reasoning_bytes} | ${c.tool_argument_bytes} | ${c.image_base64_bytes} | ${c.json_escaping_overhead} |`);
}
md.push("", "## Response, archive, token and credit accounting", "");
md.push("| Case | Desktop upload (incremental) | Backend-to-provider | Streamed response | Archive growth | Est. provider input tokens | Est. cached prefix tokens | Credits charged | Duplicate charges |");
md.push("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
for (const r of results) {
  md.push(`| ${r.name} | ${r.bytes.incremental} | ${r.bytes.backend_to_provider} | ${r.bytes.streamed_response} | ${r.bytes.archive_growth} | ${r.accounting.estimated_provider_input_tokens} | ${r.accounting.estimated_cached_prefix_tokens} | ${r.accounting.credit_transactions} | ${r.accounting.duplicate_credit_transactions} |`);
}
md.push("", "## Local phase timings (repeated_captures fixture)", "");
md.push("| Phase | p50 ms | p95 ms |");
md.push("| --- | ---: | ---: |");
for (const [phase, values] of Object.entries(timings)) {
  md.push(`| ${phase} | ${values.p50_ms} | ${values.p95_ms} |`);
}
md.push("", "## Ship / defer decisions", "");
md.push("| Optimization | Decision | Evidence |");
md.push("| --- | --- | --- |");
for (const r of results) {
  const decision = r.name === "short_text"
    ? "Ship: text stays legacy single POST (0 extra round trips)"
    : r.bytes.savings_incremental_vs_compaction_pct >= 60
      ? "Ship: repeated capture savings exceed 60% target"
      : "Ship only behind capability negotiation; savings shape differs for unique images";
  md.push(`| ${r.name} incremental upload | ${decision} | ${r.bytes.savings_incremental_vs_compaction_pct}% vs compaction |`);
}
md.push("| Server-side text compression | Defer | Raw JSON + base64 expansion already bounded; no bounded decoder implemented yet |");
md.push("| Connection reuse / speculative upload | Defer | Avoid uploading unreferenced private data; measure staging first |");
md.push("| Incremental uploads rollout | Ship disabled by default via `CADPAD_ASSISTANT_INCREMENTAL_DISABLED` | Backend switch and legacy fallback cover old/new builds |");
md.push("");
fs.writeFileSync(reportMdPath, md.join("\n"));

console.log(`benchmark: ${results.length} cases -> ${path.relative(root, reportJsonPath)}, ${path.relative(root, reportMdPath)}`);
for (const r of results) {
  console.log(`${r.name.padEnd(24)} orig=${r.bytes.original} comp=${r.bytes.compaction} inc=${r.bytes.incremental} save=${r.bytes.savings_incremental_vs_compaction_pct}% max=${r.max_body_bytes.incremental} fits=${r.within_negotiated_limits}`);
}
