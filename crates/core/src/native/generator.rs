//! Bounded, deterministic procedural generators.
//!
//! Generated logic belongs to Cadpad. A generator is a small synchronous
//! JavaScript subset evaluated in-process with no ambient capabilities: no
//! filesystem, network, process, environment, clock or randomness. Inputs are
//! explicit immutable values bound to document parameters or literals. The
//! single `generate(inputs)` function records typed native features through
//! `cad.*` and returns declared public outputs. Everything evaluated is
//! validated against the native registry before it can reach the kernel.
//!
//! Generated geometry is never stored in the document. Only the source digest,
//! bindings and output contract live in `.cadpad` files; the persistent source
//! bytes live exclusively in the digest-addressed managed store
//! `.cadpad/generators/<sha256>.js`. Inline code, arbitrary paths, URLs and
//! unknown fields are rejected. Evaluated expansions are cached separately from
//! geometry and keyed by source digest, API version, resolved input values and
//! upstream graph keys.
//!
//! Runtime decision (E01): the workspace is offline, so the evaluated choice is
//! a bounded deterministic Rust subset instead of QuickJS. See
//! [`runtime_decision`] for the alternatives, evidence and outcome.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::doc::Document;
use super::expr::Typed;
use super::registry;

pub const GENERATOR_API_VERSION: u32 = 1;
/// Runtime identity pinned with the generator API.
pub const RUNTIME_ID: &str = "cadpad-bounded-js/1";
/// Managed generator store directory, project-relative.
pub const MANAGED_DIRECTORY: &str = ".cadpad/generators";
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
pub const MAX_GENERATED_FEATURES: usize = 128;
pub const MAX_STEPS: u64 = 200_000;
pub const MAX_CALL_DEPTH: usize = 64;
pub const MAX_ARRAY_LEN: usize = 4096;
pub const MAX_OBJECT_KEYS: usize = 256;
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
pub const MAX_STRING_BYTES: usize = 4096;
pub const MAX_WALL_TIME_MS: u64 = 2_000;
/// Evaluation time shared by every generator in one document compile.
pub const MAX_TOTAL_WALL_TIME_MS: u64 = 10_000;
/// Height of one parsed expression. Left-nested chains (`a + b + c`) count too,
/// because evaluating and dropping the tree recurses once per level.
pub const MAX_SYNTAX_DEPTH: usize = 100;
/// Bytes a single evaluation may allocate for arrays, objects and strings.
pub const MAX_MEMORY_BYTES: usize = 128 * 1024 * 1024;
/// Parser recursion: one parenthesis passes several parser functions.
const MAX_PARSE_RECURSION: usize = MAX_SYNTAX_DEPTH * 6;
/// Statements and expressions being evaluated at once, across all calls.
const MAX_EVAL_DEPTH: usize = 2_000;
/// Values inspected while ordering arrays or objects in one `sort`.
const MAX_SORT_NODES: usize = 65_536;
/// Stack for the evaluation thread; the depth limits above keep well inside it.
#[cfg(not(target_family = "wasm"))]
const EVALUATION_STACK_BYTES: usize = 64 * 1024 * 1024;
const CACHE_LIMIT: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    /// Independent JavaScript API version. Unknown future versions fail closed.
    pub api: u32,
    pub source: GeneratorSource,
    /// Input bindings. Each input resolves to a document parameter or a literal
    /// scalar. Generated geometry and bytecode are never stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, GeneratorBinding>,
    /// Declared public output names. Each output maps to one emitted feature.
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Generator source reference. The only accepted form is a digest-addressed
/// entry in the managed store `.cadpad/generators/<sha256>.js`. The JSON tag
/// stays `project` so the `.cadpack` closure resolves the sidecar by path; the
/// path is never free-form: it must be the canonical location of `digest`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GeneratorSource {
    #[serde(rename = "project")]
    Managed { digest: String, path: String },
}

impl GeneratorSource {
    /// Canonical managed source for a verified digest.
    pub fn managed(digest: impl Into<String>) -> Self {
        let digest = digest.into();
        Self::Managed {
            path: managed_path(&digest),
            digest,
        }
    }
    pub fn digest(&self) -> &str {
        match self {
            Self::Managed { digest, .. } => digest,
        }
    }
    pub fn path(&self) -> &str {
        match self {
            Self::Managed { path, .. } => path,
        }
    }
}

/// Canonical managed store path for a source digest.
pub fn managed_path(digest: &str) -> String {
    format!("{MANAGED_DIRECTORY}/{digest}.js")
}

/// Digest addressed by a managed store path, when the path is canonical.
pub fn managed_digest(path: &str) -> Option<&str> {
    let digest = path
        .strip_prefix(MANAGED_DIRECTORY)?
        .strip_prefix('/')?
        .strip_suffix(".js")?;
    crate::portable::valid_hash(digest).then_some(digest)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GeneratorBinding {
    /// Bind to a document parameter. Units resolve to millimetres or degrees.
    Parameter { parameter: String },
    /// Bind to a literal scalar (number, boolean or string).
    Value { value: Value },
    /// Bind to a measurement declared in the document. Geometry-dependent
    /// inputs are never read implicitly: an undeclared measurement is rejected.
    Measurement { measurement: String },
}

/// Metadata attached to each generated plan feature. The ID is the owner
/// feature ID plus the stable emitted key; source location, owner and document
/// revision are retained for diagnostics and reference repair.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GeneratedFeatureInfo {
    pub generator: String,
    pub owner_feature: String,
    pub generator_key: String,
    pub key: String,
    pub line: usize,
    pub column: usize,
    pub source_digest: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub document_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GeneratedFeature {
    pub key: String,
    pub kind: String,
    pub operation: String,
    pub params: Value,
    pub line: usize,
    pub column: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub version: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Expansion {
    pub api: u32,
    pub source_digest: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub inputs: BTreeMap<String, Value>,
    pub features: Vec<GeneratedFeature>,
    /// Declared output name to emitted feature key.
    pub outputs: BTreeMap<String, String>,
    pub cache_key: String,
}

static EVALUATIONS: AtomicU64 = AtomicU64::new(0);
static CACHE: OnceLock<Mutex<BTreeMap<String, Expansion>>> = OnceLock::new();

/// Number of generator evaluations performed in this process. Tests use this
/// to prove validated expansions are reused without evaluating the source.
pub fn evaluation_count() -> u64 {
    EVALUATIONS.load(Ordering::SeqCst)
}

pub fn reset_evaluation_count() {
    EVALUATIONS.store(0, Ordering::SeqCst);
}

pub fn clear_cache() {
    if let Some(cache) = CACHE.get()
        && let Ok(mut cache) = cache.lock()
    {
        cache.clear();
    }
}

fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::domain(code, message)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_output(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Generated feature IDs use the owner feature ID plus the emitted stable key.
pub fn generated_feature_id(owner: &str, key: &str) -> String {
    format!("{owner}:{key}")
}

/// Add the generator document definitions to the registry-generated schema
/// without duplicating the registry as a second source of truth.
pub fn extend_schema(schema: &mut Value) {
    let Some(root) = schema.as_object_mut() else {
        return;
    };
    if let Some(properties) = root.get_mut("properties").and_then(Value::as_object_mut) {
        properties.insert(
            "generators".into(),
            json!({
                "type":"object","maxProperties":64,
                "description":"Authored generator definitions. Only the managed source digest, input bindings and output contract are stored; evaluated features are disposable caches.",
                "additionalProperties":{"$ref":"#/$defs/generator"}
            }),
        );
        properties.insert(
            "measurements".into(),
            json!({
                "type":"object","maxProperties":64,
                "description":"Declared upstream measurements. A geometry-dependent generator input must name one of these instead of reading geometry implicitly.",
                "additionalProperties":{"$ref":"#/$defs/measurement"}
            }),
        );
    }
    if let Some(defs) = root.get_mut("$defs").and_then(Value::as_object_mut) {
        defs.insert(
            "generator".into(),
            json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "api":{"const":GENERATOR_API_VERSION},
                    "description":{"type":"string","maxLength":240},
                    "source":{
                        "type":"object","additionalProperties":false,"required":["kind","path","digest"],
                        "description":"Digest-addressed managed store entry. Persistent source lives only in .cadpad/generators/<sha256>.js.",
                        "properties":{
                            "kind":{"const":"project"},
                            "path":{"type":"string","pattern":"^\\.cadpad/generators/[0-9a-f]{64}\\.js$"},
                            "digest":{"type":"string","pattern":"^[0-9a-f]{64}$"}
                        }
                    },
                    "inputs":{"type":"object","maxProperties":32,"additionalProperties":{"oneOf":[
                        {"type":"object","additionalProperties":false,"required":["kind","parameter"],"properties":{
                            "kind":{"const":"parameter"},"parameter":{"type":"string"}
                        }},
                        {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{
                            "kind":{"const":"value"},
                            "value":{"oneOf":[{"type":"number"},{"type":"boolean"},{"type":"string","maxLength":MAX_STRING_BYTES}]}
                        }},
                        {"type":"object","additionalProperties":false,"required":["kind","measurement"],"properties":{
                            "kind":{"const":"measurement"},"measurement":{"type":"string"}
                        }}
                    ]}},
                    "outputs":{"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,
                        "items":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_-]{0,63}$"}}
                },
                "required":["api","source","outputs"]
            }),
        );
        defs.insert(
            "measurement".into(),
            json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "feature":{"type":"string"},
                    "role":{"type":"string"},
                    "unit":{"type":"string"},
                    "value":{"oneOf":[{"type":"number"},{"type":"string","maxLength":MAX_STRING_BYTES}]}
                },
                "required":["feature","role","value"]
            }),
        );
        // A generator feature references one definition; generated children are
        // ordinary features produced at compile time, never authored directly.
        if let Some(part) = defs.get_mut("part").and_then(Value::as_object_mut)
            && let Some(features) = part.get_mut("properties").and_then(Value::as_object_mut)
                .and_then(|props| props.get_mut("features"))
                .and_then(Value::as_object_mut)
                .and_then(|features| features.get_mut("items"))
                .and_then(Value::as_object_mut)
            && let Some(one_of) = features.get_mut("oneOf").and_then(Value::as_array_mut)
        {
            one_of.push(json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"const":"generator"},
                    "suppressed":{"type":"boolean"},
                    "params":{"type":"object","additionalProperties":false,"properties":{
                        "generator":{"type":"string"}
                    },"required":["generator"]}
                },
                "required":["id","kind","params"]
            }));
        }
    }
}

/// Capability description consumed by desktop, CLI and MCP clients. Generated
/// signatures come from the same operation registry the validator uses.
pub fn capabilities() -> Value {
    let operations: Vec<Value> = registry::OPERATIONS
        .iter()
        .filter(|operation| operation.kind != "generator")
        .map(|operation| {
            let params: Vec<String> = operation
                .params
                .iter()
                .map(|param| {
                    let ty = serde_json::to_value(param.ty)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "value".into());
                    if param.required {
                        format!("{}: {}", param.name, ty)
                    } else {
                        format!("{}?: {}", param.name, ty)
                    }
                })
                .collect();
            json!({
                "signature": format!("cad.{}(key, {{ {} }}, operation?)", operation.kind, params.join(", ")),
                "kind": operation.kind,
                "class": operation.class,
                "operations": operation.operations,
                "params": operation.params.iter().map(|param| json!({
                    "name": param.name,
                    "type": param.ty,
                    "required": param.required,
                    "default": param.default.and_then(|text| serde_json::from_str::<Value>(text).ok()),
                    "minimum": param.minimum,
                    "maximum": param.maximum,
                    "description": param.description,
                })).collect::<Vec<_>>(),
                "returns": "feature handle passed to outputs"
            })
        })
        .collect();
    json!({
        "api_version": GENERATOR_API_VERSION,
        "operations": operations,
        "entry_point": "function generate(inputs)",
        "units": {"length":"mm","angle":"deg","scalar":"unitless"},
        "vectors": "Arrays [x, y, z] in millimetres; profile points are [x, y] in millimetres.",
        "frames": "Part-local right-handed Z-up frame. cad.rotate2d rotates profile points about a 2D centre; cad.polar places points around an axis.",
        "supported_syntax": [
            "function declarations and a top-level generate(inputs)",
            "var/let/const, arithmetic, comparison, logical operators, ?:",
            "if/else, for (C-style and for-of), while, break, continue",
            "arrays, objects, member access, indexing, push/pop/slice/concat/reverse/join/indexOf/includes/at/sort",
            "string length/slice/split/toUpperCase/toLowerCase/charAt/startsWith/endsWith/substring",
            "Math constants PI/E/SQRT2/LN2/LN10/LOG2E/LOG10E and abs/floor/ceil/round/sqrt/pow/sin/cos/tan/asin/acos/atan/atan2/min/max/hypot/sign/trunc/log/exp"
        ],
        "omitted_capabilities": [
            "filesystem, network, process, environment, clock, random, eval, Function",
            "native modules, dynamic import, asynchronous host calls, callbacks into the kernel"
        ],
        "helpers": {
            "cad.emit(key, kind, params, operation?)": "Record one typed native feature at this source location. Keys must be unique.",
            "cad.feature(key, kind, params, operation?)": "Alias of cad.emit.",
            "cad.<operation>(key, params, operation?)": "Convenience wrapper generated for every operation kind listed above.",
            "cad.vector(x, y, z)": "Return [x, y, z] in millimetres.",
            "cad.polar(radius, angle_deg, center?, z?)": "Return a point on a circle; angle in degrees, center [cx, cy] or [cx, cy, cz].",
            "cad.rotate2d(point, center, angle_deg)": "Rotate [x, y] about [cx, cy] by degrees.",
            "cad.scale2d(point, center, factor)": "Scale [x, y] about [cx, cy].",
            "cad.lerp(a, b, t)": "Interpolate numbers or same-length arrays."
        },
        "return_contract": {
            "shape": "{ outputs: { <declared-output>: <handle returned by cad.emit> } }",
            "errors": [
                "GENERATOR_SYNTAX", "GENERATOR_ERROR", "GENERATOR_LIMIT",
                "GENERATOR_OUTPUT", "GENERATOR_KEY_COLLISION", "GENERATOR_INVALID_PARAMETER",
                "GENERATOR_SOURCE_MISSING", "GENERATOR_STORE_CONFLICT", "GENERATOR_CANCELLED",
                "SOURCE_DIGEST_MISMATCH",
                "UNDECLARED_MEASUREMENT", "UNSUPPORTED_GENERATOR_API"
            ]
        },
        "storage": {
            "managed_store": MANAGED_DIRECTORY,
            "naming": "<sha256>.js",
            "source_contract": "Source is digest-addressed; the JSON stores the digest, bindings and output contract only.",
            "rejected": ["inline_code", "arbitrary_path", "remote_source", "unknown_field"],
            "examples_version": GENERATOR_API_VERSION,
            "examples": "See `generator_examples` in native capabilities."
        },
        "runtime": {
            "id": RUNTIME_ID,
            "state": "runs automatically inside the sandbox; every evaluation is bounded by `limits`"
        },
        "limits": {
            "source_bytes": MAX_SOURCE_BYTES,
            "steps": MAX_STEPS,
            "call_depth": MAX_CALL_DEPTH,
            "array_length": MAX_ARRAY_LEN,
            "object_keys": MAX_OBJECT_KEYS,
            "string_bytes": MAX_STRING_BYTES,
            "output_bytes": MAX_OUTPUT_BYTES,
            "generated_features": MAX_GENERATED_FEATURES,
            "wall_time_ms": MAX_WALL_TIME_MS,
            "total_wall_time_ms": MAX_TOTAL_WALL_TIME_MS,
            "syntax_depth": MAX_SYNTAX_DEPTH,
            "memory_bytes": MAX_MEMORY_BYTES
        }
    })
}

/// Reject every generator source that is not a digest-addressed managed store
/// entry. Applied to raw JSON before typed deserialization so inline code,
/// arbitrary paths, URLs and unknown fields fail with an attributable error
/// instead of a schema mismatch.
pub fn validate_source_object(generator_id: &str, value: &Value) -> Result<()> {
    let reject = |reason: &str, message: String| {
        invalid("INVALID_GENERATOR", message)
            .with_details(json!({"generator": generator_id, "reason": reason}))
    };
    let Some(object) = value.as_object() else {
        return Err(reject(
            "malformed_source",
            format!("Generator `{generator_id}` source must be an object"),
        ));
    };
    match object.get("kind").and_then(Value::as_str) {
        Some("project") => {}
        Some("inline") => {
            return Err(reject(
                "inline_code",
                format!(
                    "Generator `{generator_id}` stores code inline; persistent source lives only in {MANAGED_DIRECTORY}/<sha256>.js"
                ),
            ));
        }
        Some("url" | "remote" | "http" | "https") => {
            return Err(reject(
                "remote_source",
                format!("Generator `{generator_id}` may not load source from a URL"),
            ));
        }
        Some(other) => {
            return Err(reject(
                "unknown_kind",
                format!("Generator `{generator_id}` source kind `{other}` is unsupported"),
            ));
        }
        None => {
            return Err(reject(
                "missing_kind",
                format!("Generator `{generator_id}` source needs `kind: \"project\"`"),
            ));
        }
    }
    for key in object.keys() {
        if !matches!(key.as_str(), "kind" | "path" | "digest") {
            return Err(reject(
                "unknown_field",
                format!("Generator `{generator_id}` source has unsupported field `{key}`"),
            ));
        }
    }
    let Some(digest) = object.get("digest").and_then(Value::as_str) else {
        return Err(reject(
            "missing_digest",
            format!("Generator `{generator_id}` managed source needs a SHA-256 digest"),
        ));
    };
    if !crate::portable::valid_hash(digest) {
        return Err(reject(
            "invalid_digest",
            format!("Generator `{generator_id}` source digest must be 64 lowercase hex characters"),
        ));
    }
    let Some(path) = object.get("path").and_then(Value::as_str) else {
        return Err(reject(
            "missing_path",
            format!("Generator `{generator_id}` managed source needs its store path"),
        ));
    };
    if path.contains("://") || path.contains('\\') || path.contains(':') {
        return Err(reject(
            "remote_source",
            format!("Generator `{generator_id}` source path must stay inside {MANAGED_DIRECTORY}"),
        ));
    }
    if path != managed_path(digest) {
        return Err(reject(
            "arbitrary_path",
            format!(
                "Generator `{generator_id}` source path must be the canonical managed path {}",
                managed_path(digest)
            ),
        ));
    }
    Ok(())
}

/// Validate every generator source in a raw document value before typed
/// deserialization, so inline code, URLs, arbitrary paths and unknown fields
/// fail with a named reason instead of a schema mismatch.
pub fn validate_generators_value(value: &Value) -> Result<()> {
    let Some(generators) = value.get("generators").and_then(Value::as_object) else {
        return Ok(());
    };
    for (id, generator) in generators {
        let Some(source) = generator.get("source") else {
            return Err(invalid(
                "INVALID_GENERATOR",
                format!("Generator `{id}` needs a managed source"),
            )
            .with_details(json!({"generator": id, "reason": "missing_source"})));
        };
        validate_source_object(id, source)?;
    }
    Ok(())
}

/// Validate generator definitions and generator features before compilation.
pub fn validate_document(document: &Document) -> Result<()> {
    for (id, generator) in &document.generators {
        if !super::doc::valid_id(id) || id.len() > 128 {
            return Err(invalid(
                "INVALID_GENERATOR",
                format!("Generator ID `{id}` is invalid"),
            ));
        }
        if generator.api != GENERATOR_API_VERSION {
            return Err(invalid(
                "UNSUPPORTED_GENERATOR_API",
                format!(
                    "Generator `{id}` uses API {} but this app supports {GENERATOR_API_VERSION}",
                    generator.api
                ),
            )
            .with_details(json!({"generator":id,"api":generator.api,"supported":GENERATOR_API_VERSION})));
        }
        match &generator.source {
            GeneratorSource::Managed { digest, path } => {
                if !crate::portable::valid_hash(digest) {
                    return Err(invalid(
                        "INVALID_GENERATOR",
                        format!("Generator `{id}` managed source needs a 64-hex SHA-256 digest"),
                    ));
                }
                if path != &managed_path(digest) {
                    return Err(invalid(
                        "INVALID_GENERATOR",
                        format!(
                            "Generator `{id}` source path `{path}` is not the managed store path for its digest"
                        ),
                    ));
                }
            }
        }
        if generator.inputs.len() > 32 {
            return Err(invalid(
                "GENERATOR_LIMIT",
                format!("Generator `{id}` declares more than 32 inputs"),
            ));
        }
        for (name, binding) in &generator.inputs {
            if !valid_name(name) {
                return Err(invalid(
                    "INVALID_GENERATOR",
                    format!("Generator `{id}` input name `{name}` is invalid"),
                ));
            }
            match binding {
                GeneratorBinding::Parameter { parameter } => {
                    if !document.parameters.contains_key(parameter) {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Generator `{id}` input `{name}` binds missing parameter `{parameter}`"
                            ),
                        ));
                    }
                }
                GeneratorBinding::Value { value } => {
                    let valid = match value {
                        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
                        Value::Bool(_) => true,
                        Value::String(text) => text.len() <= MAX_STRING_BYTES,
                        _ => false,
                    };
                    if !valid {
                        return Err(invalid(
                            "INVALID_GENERATOR",
                            format!(
                                "Generator `{id}` input `{name}` must be a finite scalar (number, boolean or string)"
                            ),
                        ));
                    }
                }
                GeneratorBinding::Measurement { measurement } => {
                    if !document.measurements.contains_key(measurement) {
                        return Err(invalid(
                            "UNDECLARED_MEASUREMENT",
                            format!(
                                "Generator `{id}` input `{name}` binds undeclared measurement `{measurement}`; declare it under `measurements` instead of reading geometry implicitly"
                            ),
                        )
                        .with_details(json!({
                            "generator": id,
                            "input": name,
                            "measurement": measurement
                        })));
                    }
                }
            }
        }
        if generator.outputs.is_empty() || generator.outputs.len() > 64 {
            return Err(invalid(
                "INVALID_GENERATOR",
                format!("Generator `{id}` needs 1 to 64 declared outputs"),
            ));
        }
        let mut outputs = BTreeSet::new();
        for output in &generator.outputs {
            if !valid_output(output) || !outputs.insert(output.as_str()) {
                return Err(invalid(
                    "INVALID_GENERATOR",
                    format!("Generator `{id}` output `{output}` is invalid or duplicated"),
                ));
            }
        }
        if generator
            .description
            .as_ref()
            .is_some_and(|text| text.chars().count() > 240)
        {
            return Err(invalid(
                "INVALID_GENERATOR",
                format!("Generator `{id}` description is too long"),
            ));
        }
    }
    for part in &document.parts {
        for feature in &part.features {
            if feature.kind != "generator" {
                continue;
            }
            if feature.operation.is_some() {
                return Err(invalid(
                    "INVALID_GENERATOR",
                    format!(
                        "Generator feature `{}` records operations on generated children",
                        feature.id
                    ),
                ));
            }
            for key in feature.params.keys() {
                if key != "generator" {
                    return Err(invalid(
                        "UNKNOWN_PARAMETER",
                        format!(
                            "Generator feature `{}` has unknown parameter `{key}`",
                            feature.id
                        ),
                    ));
                }
            }
            let generator_id = feature
                .params
                .get("generator")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    invalid(
                        "MISSING_PARAMETER",
                        format!("Generator feature `{}` needs `generator`", feature.id),
                    )
                })?;
            if !document.generators.contains_key(generator_id) {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Generator feature `{}` references missing generator `{generator_id}`",
                        feature.id
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Resolve generator input bindings to explicit immutable values in mm/deg.
/// Parameter and declared measurement bindings stay live across edits;
/// literal values stay fixed.
pub fn resolve_inputs(
    generator: &Generator,
    document: &Document,
    resolved: &BTreeMap<String, Typed>,
) -> Result<BTreeMap<String, Value>> {
    let mut inputs = BTreeMap::new();
    let measurements = if generator
        .inputs
        .values()
        .any(|binding| matches!(binding, GeneratorBinding::Measurement { .. }))
    {
        document.resolve_measurements(resolved)?
    } else {
        BTreeMap::new()
    };
    for (name, binding) in &generator.inputs {
        let value = match binding {
            GeneratorBinding::Parameter { parameter } => {
                let typed = resolved.get(parameter).copied().ok_or_else(|| {
                    invalid(
                        "UNKNOWN_REFERENCE",
                        format!("Generator input `{name}` binds unknown parameter `{parameter}`"),
                    )
                })?;
                plan_number(name, typed)?
            }
            GeneratorBinding::Value { value } => value.clone(),
            GeneratorBinding::Measurement { measurement } => {
                let typed = measurements.get(measurement).copied().ok_or_else(|| {
                    invalid(
                        "UNDECLARED_MEASUREMENT",
                        format!(
                            "Generator input `{name}` binds undeclared measurement `{measurement}`"
                        ),
                    )
                    .with_details(json!({"input": name, "measurement": measurement}))
                })?;
                plan_number(name, typed)?
            }
        };
        inputs.insert(name.clone(), value);
    }
    Ok(inputs)
}

fn plan_number(name: &str, typed: Typed) -> Result<Value> {
    let number = match typed.dim {
        super::expr::Dim::Angle => typed.value.to_degrees(),
        _ => typed.value,
    };
    if !number.is_finite() {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("Generator input `{name}` resolved to a non-finite value"),
        ));
    }
    Ok(json!(number))
}

/// Verify and return the managed generator source bytes, digest and metadata.
/// Bytes are hashed before use; a missing or changed sidecar fails closed.
pub fn resolve_source(
    generator_id: &str,
    generator: &Generator,
    sources: &BTreeMap<String, String>,
) -> Result<(String, String, String, Option<String>)> {
    let GeneratorSource::Managed { digest, path } = &generator.source;
    if !crate::portable::valid_hash(digest) || path != &managed_path(digest) {
        return Err(invalid(
            "INVALID_GENERATOR",
            format!("Generator `{generator_id}` does not reference the managed store canonically"),
        ));
    }
    let code = sources.get(path).cloned().ok_or_else(|| {
        invalid(
            "GENERATOR_SOURCE_MISSING",
            format!(
                "Generator `{generator_id}` source `{path}` is missing from this project"
            ),
        )
        .with_details(json!({
            "generator": generator_id,
            "path": path,
            "digest": digest,
            "safe_action": "restore_managed_source"
        }))
    })?;
    if code.len() > MAX_SOURCE_BYTES {
        return Err(invalid(
            "GENERATOR_LIMIT",
            format!("Generator `{generator_id}` source `{path}` exceeds {MAX_SOURCE_BYTES} bytes"),
        ));
    }
    let actual = sha256_hex(code.as_bytes());
    if &actual != digest {
        return Err(invalid(
            "SOURCE_DIGEST_MISMATCH",
            format!("Generator `{generator_id}` source `{path}` no longer matches the digest saved in this model"),
        )
        .with_details(json!({
            "generator":generator_id,
            "path":path,
            "expected":digest,
            "actual":actual,
            "safe_action": "restore_or_retry"
        })));
    }
    Ok((code, actual, "managed".into(), Some(path.clone())))
}

/// Cache key covers source bytes, API version, resolved input values, declared
/// output contract and the upstream graph key. It never executes the source.
pub fn expansion_cache_key(
    generator: &Generator,
    source_digest: &str,
    inputs: &BTreeMap<String, Value>,
    upstream_key: &str,
) -> String {
    let canonical = json!({
        "kind":"generator_expansion",
        "api":generator.api,
        "source_digest":source_digest,
        "inputs":inputs,
        "declared_outputs":generator.outputs,
        "upstream":upstream_key,
    });
    sha256_hex(&serde_json::to_vec(&canonical).unwrap_or_default())
}

/// Polled while the evaluator runs; returning `true` interrupts the evaluation
/// and discards any partial result so cancelled revisions never publish.
pub type CancelCheck = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// Expand a generator, reusing a previously validated expansion when possible.
pub fn expand(
    generator_id: &str,
    generator: &Generator,
    inputs: &BTreeMap<String, Value>,
    sources: &BTreeMap<String, String>,
    upstream_key: &str,
) -> Result<Expansion> {
    expand_cancellable(generator_id, generator, inputs, sources, upstream_key, None)
}

/// Expand a generator with an interrupt check. Cancelled, failed and invalid
/// evaluations are never cached; only validated expansions are.
pub fn expand_cancellable(
    generator_id: &str,
    generator: &Generator,
    inputs: &BTreeMap<String, Value>,
    sources: &BTreeMap<String, String>,
    upstream_key: &str,
    cancelled: Option<&CancelCheck>,
) -> Result<Expansion> {
    let (code, digest, source_kind, source_path) = resolve_source(generator_id, generator, sources)?;
    let cache_key = expansion_cache_key(generator, &digest, inputs, upstream_key);
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(found) = cache.get(&cache_key)
    {
        return Ok(found.clone());
    }
    EVALUATIONS.fetch_add(1, Ordering::SeqCst);
    let mut expansion = evaluate(
        generator_id,
        generator,
        inputs,
        &code,
        &digest,
        &source_kind,
        source_path.clone(),
        &cache_key,
        cancelled,
    )?;
    expansion.api = generator.api;
    expansion.source_digest = digest;
    expansion.source_kind = source_kind;
    expansion.source_path = source_path;
    expansion.inputs = inputs.clone();
    expansion.cache_key = cache_key.clone();
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= CACHE_LIMIT {
            if let Some(first) = cache.keys().next().cloned() {
                cache.remove(&first);
            }
        }
        cache.insert(cache_key, expansion.clone());
    }
    Ok(expansion)
}

fn validate_emitted_feature(
    value: &Value,
    position: (usize, usize),
    index: usize,
) -> Result<(String, String, String, Value, u32)> {
    let error = |message: String| {
        invalid("GENERATOR_INVALID_PARAMETER", message)
            .with_details(json!({"feature_index":index,"line":position.0,"column":position.1}))
    };
    let Some(object) = value.as_object() else {
        return Err(error("Emitted feature must be an object".into()));
    };
    let key = object
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| error("Emitted feature needs a string `key`".into()))?;
    if !valid_output(key) {
        return Err(error(format!(
            "Emitted feature key `{key}` must match ^[A-Za-z][A-Za-z0-9_-]{{0,63}}$"
        )));
    }
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| error(format!("Emitted feature `{key}` needs a string `kind`")))?;
    if kind == "generator" {
        return Err(error("Generated features cannot nest generators".into()));
    }
    let spec = registry::operation(kind).ok_or_else(|| {
        error(format!(
            "Emitted feature `{key}` uses unsupported kind `{kind}`"
        ))
        .with_details(json!({"feature":key,"kind":kind,"line":position.0,"column":position.1}))
    })?;
    let operation = object
        .get("operation")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| match spec.class {
            registry::OperationClass::Cut => "cut".into(),
            _ => "add".into(),
        });
    if !spec.operations.contains(&operation.as_str()) {
        return Err(error(format!(
            "Emitted feature `{key}` ({kind}) cannot use operation `{operation}`"
        ))
        .with_details(json!({"feature":key,"kind":kind,"operation":operation,"allowed":spec.operations})));
    }
    let params = object
        .get("params")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let Some(params_object) = params.as_object() else {
        return Err(error(format!(
            "Emitted feature `{key}` params must be an object"
        )));
    };
    for name in params_object.keys() {
        if registry::param(spec, name).is_none() {
            return Err(error(format!(
                "Emitted feature `{key}` ({kind}) has unknown parameter `{name}`"
            ))
            .with_details(json!({"feature":key,"kind":kind,"parameter":name})));
        }
    }
    for param in spec.params {
        let Some(value) = params_object.get(param.name) else {
            if param.required {
                return Err(error(format!(
                    "Emitted feature `{key}` ({kind}) requires `{}`",
                    param.name
                ))
                .with_details(json!({"feature":key,"kind":kind,"parameter":param.name})));
            }
            continue;
        };
        validate_param_value(key, kind, param, value).map_err(|message| {
            error(message).with_details(json!({
                "feature":key,"kind":kind,"parameter":param.name,"line":position.0,"column":position.1
            }))
        })?;
    }
    Ok((
        key.to_owned(),
        kind.to_owned(),
        operation,
        params,
        spec.version,
    ))
}

fn validate_param_value(
    feature: &str,
    kind: &str,
    param: &registry::ParamSpec,
    value: &Value,
) -> std::result::Result<(), String> {
    use registry::ParamType as T;
    let number = |value: &Value| -> std::result::Result<f64, String> {
        let number = value
            .as_f64()
            .ok_or_else(|| format!("Feature `{feature}` ({kind}) parameter `{}` needs a number", param.name))?;
        if !number.is_finite() {
            return Err(format!(
                "Feature `{feature}` ({kind}) parameter `{}` must be finite",
                param.name
            ));
        }
        if let Some(minimum) = param.minimum
            && number < minimum
        {
            return Err(format!(
                "Feature `{feature}` ({kind}) parameter `{}` is below {minimum}",
                param.name
            ));
        }
        if let Some(maximum) = param.maximum
            && number > maximum
        {
            return Err(format!(
                "Feature `{feature}` ({kind}) parameter `{}` exceeds {maximum}",
                param.name
            ));
        }
        Ok(number)
    };
    let vector = |value: &Value, length: usize, numbers_only: bool| -> std::result::Result<(), String> {
        let Some(items) = value.as_array() else {
            return Err(format!(
                "Feature `{feature}` ({kind}) parameter `{}` needs {length} values",
                param.name
            ));
        };
        if items.len() != length {
            return Err(format!(
                "Feature `{feature}` ({kind}) parameter `{}` needs {length} values",
                param.name
            ));
        }
        if numbers_only {
            for item in items {
                number(item)?;
            }
        }
        Ok(())
    };
    let positive = matches!(
        (kind, param.name),
        ("cylinder", "diameter" | "height")
            | ("sphere", "diameter")
            | ("hole", "diameter")
            | ("hole_pattern", "diameter")
            | ("counterbore", "diameter" | "counterbore_diameter" | "counterbore_depth")
            | ("countersink", "diameter" | "countersink_diameter")
            | ("pocket", "depth")
            | ("fillet", "radius")
            | ("chamfer", "distance")
            | ("shell", "thickness")
            | ("offset", "distance")
            | ("extrude", "height")
            | ("revolve", "angle")
    );
    if positive && value.as_f64().is_some_and(|number| number <= 0.0) {
        return Err(format!(
            "Feature `{feature}` ({kind}) parameter `{}` must be greater than zero",
            param.name
        ));
    }
    match param.ty {
        T::Length | T::Angle | T::Scalar => {
            number(value)?;
        }
        T::Count => {
            let count = number(value)?;
            if count.fract() != 0.0 || count < 0.0 {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a non-negative integer",
                    param.name
                ));
            }
        }
        T::Bool => {
            if !value.is_boolean() {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a boolean",
                    param.name
                ));
            }
        }
        T::Lengths => {
            let Some(items) = value.as_array() else {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a list of numbers",
                    param.name
                ));
            };
            if items.is_empty() || items.len() > 4096 {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` has an unsupported list size",
                    param.name
                ));
            }
            for item in items {
                number(item)?;
            }
        }
        T::Angles3 => {
            vector(value, 3, true)?;
        }
        T::Lengths3 => {
            vector(value, 3, true)?;
            if kind == "box"
                && param.name == "size"
                && value
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item.as_f64().is_none_or(|v| v <= 0.0)))
            {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `size` needs positive x, y and z"
                ));
            }
        }
        T::Axis => {
            if !matches!(value.as_str(), Some("x" | "y" | "z" | "-x" | "-y" | "-z")) {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a principal axis",
                    param.name
                ));
            }
        }
        T::Anchor => {
            if !matches!(value.as_str(), Some("corner" | "center")) {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs corner or center",
                    param.name
                ));
            }
        }
        T::EdgeSelector => {
            registry::validate_edge_selector(value, param.name == "edges").map_err(|message| {
                format!(
                    "Feature `{feature}` ({kind}) parameter `{}`: {message}",
                    param.name
                )
            })?;
        }
        T::Text => {
            if !value.is_string() {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs text",
                    param.name
                ));
            }
        }
        T::UnitVector => {
            let Some(items) = value.as_array() else {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a vector",
                    param.name
                ));
            };
            if items.len() != 3 {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a vector",
                    param.name
                ));
            }
            let mut nonzero = false;
            for item in items {
                let v = number(item)?;
                nonzero |= v != 0.0;
            }
            if !nonzero {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` is a zero vector",
                    param.name
                ));
            }
        }
        T::Profile => {
            let Some(object) = value.as_object() else {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a profile object",
                    param.name
                ));
            };
            let Some(kind) = object.get("kind").and_then(Value::as_str) else {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` profile needs `kind`",
                    param.name
                ));
            };
            if !matches!(
                kind,
                "polygon" | "rectangle" | "circle" | "slot" | "bezier" | "bspline"
            ) {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` profile kind `{kind}` is unsupported",
                    param.name
                ));
            }
            if let Some(holes) = object.get("holes") {
                let Some(holes) = holes.as_array() else {
                    return Err(format!(
                        "Feature `{feature}` ({kind}) parameter `{}` profile holes must be a list",
                        param.name
                    ));
                };
                if holes.len() > 32 {
                    return Err(format!(
                        "Feature `{feature}` ({kind}) parameter `{}` has too many profile holes",
                        param.name
                    ));
                }
            }
            validate_finite_json(value, 0)?;
        }
        T::Path => {
            validate_finite_json(value, 0)?;
        }
        T::Sections => {
            let Some(sections) = value.as_array() else {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs a list of sections",
                    param.name
                ));
            };
            if sections.len() < 2 || sections.len() > 32 {
                return Err(format!(
                    "Feature `{feature}` ({kind}) parameter `{}` needs 2 to 32 sections",
                    param.name
                ));
            }
            validate_finite_json(value, 0)?;
        }
    }
    if let Some(default) = param.default
        && value.is_string()
        && matches!(param.ty, T::Text | T::Axis | T::Anchor | T::EdgeSelector)
    {
        let _ = default;
    }
    Ok(())
}

fn validate_finite_json(value: &Value, depth: usize) -> std::result::Result<(), String> {
    if depth > 16 {
        return Err("Generated parameter nesting exceeds 16 levels".into());
    }
    match value {
        Value::Number(number) => {
            if number.as_f64().is_none_or(|v| !v.is_finite()) {
                return Err("Generated parameter contains a non-finite number".into());
            }
        }
        Value::Array(items) => {
            if items.len() > 4096 {
                return Err("Generated parameter array is too large".into());
            }
            for item in items {
                validate_finite_json(item, depth + 1)?;
            }
        }
        Value::Object(object) => {
            if object.len() > MAX_OBJECT_KEYS {
                return Err("Generated parameter object has too many keys".into());
            }
            for (key, item) in object {
                if matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
                    return Err("Generated parameter contains a forbidden key".into());
                }
                validate_finite_json(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// Count one evaluation towards the time shared by a whole document compile, so
/// many slow generators cannot add up to an unbounded wait.
pub fn charge_total_time(used: &mut Duration, elapsed: Duration, generator_id: &str) -> Result<()> {
    *used += elapsed;
    if *used > Duration::from_millis(MAX_TOTAL_WALL_TIME_MS) {
        return Err(invalid(
            "GENERATOR_LIMIT",
            format!(
                "Generator limit: this model's generators exceeded {MAX_TOTAL_WALL_TIME_MS} ms in total"
            ),
        )
        .with_details(json!({"generator": generator_id})));
    }
    Ok(())
}

/// Evaluate on a dedicated thread with a known stack size, so the depth limits
/// hold on any caller and an interpreter panic becomes an ordinary error.
#[allow(clippy::too_many_arguments)]
fn evaluate(
    generator_id: &str,
    generator: &Generator,
    inputs: &BTreeMap<String, Value>,
    code: &str,
    digest: &str,
    source_kind: &str,
    source_path: Option<String>,
    cache_key: &str,
    cancelled: Option<&CancelCheck>,
) -> Result<Expansion> {
    let run = move || {
        evaluate_here(
            generator_id,
            generator,
            inputs,
            code,
            digest,
            source_kind,
            source_path,
            cache_key,
            cancelled,
        )
    };
    #[cfg(target_family = "wasm")]
    return run();
    #[cfg(not(target_family = "wasm"))]
    std::thread::scope(|scope| {
        let failed = |message: &str| {
            invalid(
                "GENERATOR_ERROR",
                format!("Generator `{generator_id}`: {message}"),
            )
            .with_details(json!({"generator": generator_id}))
        };
        std::thread::Builder::new()
            .name("cadpad-generator".into())
            .stack_size(EVALUATION_STACK_BYTES)
            .spawn_scoped(scope, run)
            .map_err(|_| failed("evaluation could not start"))?
            .join()
            .unwrap_or_else(|_| Err(failed("evaluation stopped unexpectedly")))
    })
}

#[allow(clippy::too_many_arguments)]
fn evaluate_here(
    generator_id: &str,
    generator: &Generator,
    inputs: &BTreeMap<String, Value>,
    code: &str,
    digest: &str,
    source_kind: &str,
    source_path: Option<String>,
    cache_key: &str,
    cancelled: Option<&CancelCheck>,
) -> Result<Expansion> {
    let tokens = Lexer::new(code).lex().map_err(|message| {
        invalid("GENERATOR_SYNTAX", format!("Generator `{generator_id}`: {message}"))
    })?;
    let program = Parser::new(tokens).parse_program().map_err(|message| {
        invalid("GENERATOR_SYNTAX", format!("Generator `{generator_id}`: {message}"))
    })?;
    let inputs_value = json_to_val(&Value::Object(inputs.clone().into_iter().collect()));
    // Fresh state per evaluation: locals, functions, emitted keys and the
    // input clone never carry over from an earlier run.
    let mut runtime = Runtime::new(generator, cancelled.cloned());
    let annotate = |error: Error| -> Error {
        match error {
            Error::Domain {
                code,
                message,
                details,
            } => {
                let mut details = if details.is_object() {
                    details
                } else {
                    json!({})
                };
                if let Some(object) = details.as_object_mut() {
                    object
                        .entry("generator".to_owned())
                        .or_insert_with(|| json!(generator_id));
                }
                let message = if message.contains(generator_id) {
                    message
                } else {
                    format!("Generator `{generator_id}`: {message}")
                };
                Error::Domain {
                    code,
                    message,
                    details,
                }
            }
            other => other,
        }
    };
    runtime
        .run_program(&program, inputs_value)
        .map_err(&annotate)?;
    let outputs = runtime.validate_outputs().map_err(&annotate)?;
    let features = runtime
        .emitted
        .iter()
        .map(|emitted| {
            let (key, kind, operation, params, version) =
                validate_emitted_feature(&emitted.value, emitted.position, 0)?;
            Ok(GeneratedFeature {
                key: key.clone(),
                kind,
                operation,
                params,
                line: emitted.position.0,
                column: emitted.position.1,
                output: outputs
                    .iter()
                    .find(|(_, target)| **target == key)
                    .map(|(name, _)| name.clone()),
                version,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let size = serde_json::to_vec(&features).map(|bytes| bytes.len()).unwrap_or(0);
    if size > MAX_OUTPUT_BYTES {
        return Err(invalid(
            "GENERATOR_LIMIT",
            format!("Generator `{generator_id}` output exceeds {MAX_OUTPUT_BYTES} bytes"),
        ));
    }
    Ok(Expansion {
        api: generator.api,
        source_digest: digest.to_owned(),
        source_kind: source_kind.to_owned(),
        source_path,
        inputs: inputs.clone(),
        features,
        outputs,
        cache_key: cache_key.to_owned(),
    })
}

// ---------------------------------------------------------------------------
// JavaScript subset lexer and parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Number(f64),
    String(String),
    Ident(String),
    Punct(String),
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Tok,
    line: usize,
    column: usize,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    index: usize,
    line: usize,
    column: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            bytes: source.as_bytes(),
            index: 0,
            line: 1,
            column: 1,
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.index += 1;
        if byte == b'\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(byte)
    }
    fn lex(mut self) -> std::result::Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.bump();
                }
                b'/' if self.bytes.get(self.index + 1) == Some(&b'/') => {
                    while let Some(byte) = self.bump() {
                        if byte == b'\n' {
                            break;
                        }
                    }
                }
                b'/' if self.bytes.get(self.index + 1) == Some(&b'*') => {
                    self.bump();
                    self.bump();
                    let mut closed = false;
                    while let Some(byte) = self.bump() {
                        if byte == b'*' && self.peek() == Some(b'/') {
                            self.bump();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err("unterminated block comment".into());
                    }
                }
                b'0'..=b'9' | b'.' if byte != b'.' || self.bytes.get(self.index + 1).is_some_and(u8::is_ascii_digit) => {
                    let line = self.line;
                    let column = self.column;
                    let start = self.index;
                    let mut seen_dot = false;
                    let mut seen_exp = false;
                    while let Some(byte) = self.peek() {
                        match byte {
                            b'0'..=b'9' => {
                                self.bump();
                            }
                            b'.' if !seen_dot && !seen_exp => {
                                seen_dot = true;
                                self.bump();
                            }
                            b'e' | b'E' if !seen_exp => {
                                seen_exp = true;
                                self.bump();
                                if matches!(self.peek(), Some(b'+' | b'-')) {
                                    self.bump();
                                }
                            }
                            _ => break,
                        }
                    }
                    let text = std::str::from_utf8(&self.bytes[start..self.index]).unwrap_or("");
                    let number: f64 = text
                        .parse()
                        .map_err(|_| format!("line {line}:{column}: invalid number `{text}`"))?;
                    if !number.is_finite() {
                        return Err(format!("line {line}:{column}: numbers must be finite"));
                    }
                    tokens.push(Token {
                        kind: Tok::Number(number),
                        line,
                        column,
                    });
                }
                b'"' | b'\'' => {
                    let line = self.line;
                    let column = self.column;
                    let quote = self.bump().unwrap();
                    let mut text = String::new();
                    let mut closed = false;
                    while let Some(byte) = self.bump() {
                        if byte == quote {
                            closed = true;
                            break;
                        }
                        if byte == b'\n' {
                            return Err(format!("line {line}:{column}: unterminated string"));
                        }
                        if byte == b'\\' {
                            let Some(escape) = self.bump() else {
                                return Err(format!("line {line}:{column}: unterminated escape"));
                            };
                            text.push(match escape {
                                b'n' => '\n',
                                b'r' => '\r',
                                b't' => '\t',
                                b'\\' => '\\',
                                b'"' => '"',
                                b'\'' => '\'',
                                other => {
                                    return Err(format!(
                                        "line {line}:{column}: unsupported escape `\\{}`",
                                        other as char
                                    ));
                                }
                            });
                        } else {
                            // Keep UTF-8 multi-byte characters together.
                            if byte < 0x80 {
                                text.push(byte as char);
                            } else {
                                let start = self.index - 1;
                                let width = if byte & 0xE0 == 0xC0 {
                                    2
                                } else if byte & 0xF0 == 0xE0 {
                                    3
                                } else if byte & 0xF8 == 0xF0 {
                                    4
                                } else {
                                    1
                                };
                                for _ in 1..width {
                                    self.bump();
                                }
                                let end = self.index.min(self.bytes.len());
                                text.push_str(
                                    std::str::from_utf8(&self.bytes[start..end]).unwrap_or(""),
                                );
                            }
                        }
                        if text.len() > MAX_STRING_BYTES {
                            return Err(format!(
                                "line {line}:{column}: string exceeds {MAX_STRING_BYTES} bytes"
                            ));
                        }
                    }
                    if !closed {
                        return Err(format!("line {line}:{column}: unterminated string"));
                    }
                    tokens.push(Token {
                        kind: Tok::String(text),
                        line,
                        column,
                    });
                }
                b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$' => {
                    let line = self.line;
                    let column = self.column;
                    let start = self.index;
                    while let Some(byte) = self.peek() {
                        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let text = std::str::from_utf8(&self.bytes[start..self.index])
                        .unwrap_or("")
                        .to_string();
                    tokens.push(Token {
                        kind: Tok::Ident(text),
                        line,
                        column,
                    });
                }
                _ => {
                    let line = self.line;
                    let column = self.column;
                    let rest = &self.bytes[self.index..];
                    let multi = ["===", "!==", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "++", "--", "**"]
                        .into_iter()
                        .find(|op| rest.starts_with(op.as_bytes()))
                        .filter(|op| !matches!(*op, "==" | "!=" | "**") || !rest.starts_with(b"==="))
                        .map(|op| op.to_string());
                    if let Some(op) = multi {
                        for _ in 0..op.len() {
                            self.bump();
                        }
                        tokens.push(Token {
                            kind: Tok::Punct(op),
                            line,
                            column,
                        });
                    } else if b"{}()[];,.?:+-*/%<>!=".contains(&byte) {
                        let op = (byte as char).to_string();
                        self.bump();
                        tokens.push(Token {
                            kind: Tok::Punct(op),
                            line,
                            column,
                        });
                    } else {
                        return Err(format!(
                            "line {line}:{column}: unexpected character `{}`",
                            byte as char
                        ));
                    }
                }
            }
        }
        tokens.push(Token {
            kind: Tok::Eof,
            line: self.line,
            column: self.column,
        });
        Ok(tokens)
    }
}

#[derive(Clone, Debug)]
enum Expr {
    Number(f64),
    String(String),
    Bool(bool),
    Null,
    Ident(String, (usize, usize)),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Member(Box<Expr>, String, (usize, usize)),
    Index(Box<Expr>, Box<Expr>, (usize, usize)),
    Call(Box<Expr>, Vec<Expr>, (usize, usize)),
    Binary(String, Box<Expr>, Box<Expr>, (usize, usize)),
    Unary(String, Box<Expr>, (usize, usize)),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(String, Box<Expr>, Box<Expr>, (usize, usize)),
    Update(String, bool, Box<Expr>, (usize, usize)),
}

#[derive(Clone, Debug)]
enum Stmt {
    Var(Vec<(String, Option<Expr>)>, bool),
    Expr(Expr),
    Return(Option<Expr>, (usize, usize)),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Vec<Stmt>),
    For {
        init: Option<Box<Stmt>>,
        condition: Option<Expr>,
        post: Option<Expr>,
        body: Box<Stmt>,
    },
    ForOf {
        name: String,
        iterable: Expr,
        body: Box<Stmt>,
    },
    While(Expr, Box<Stmt>),
    Break,
    Continue,
    Function {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
    },
    Empty,
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    recursion: usize,
    /// Height of the expression parsed last.
    height: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            index: 0,
            recursion: 0,
            height: 0,
        }
    }
    fn too_deep(&self) -> String {
        let token = self.peek();
        format!(
            "line {}:{}: code is nested too deeply (limit {MAX_SYNTAX_DEPTH})",
            token.line, token.column
        )
    }
    /// Run one recursive parser step within the recursion limit.
    fn nested<T>(
        &mut self,
        step: impl FnOnce(&mut Self) -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        if self.recursion >= MAX_PARSE_RECURSION {
            return Err(self.too_deep());
        }
        self.recursion += 1;
        let result = step(self);
        self.recursion -= 1;
        result
    }
    /// Record that a node was built on top of children of height `children`.
    fn grow(&mut self, children: usize) -> std::result::Result<(), String> {
        self.height = children + 1;
        if self.height > MAX_SYNTAX_DEPTH {
            return Err(self.too_deep());
        }
        Ok(())
    }
    fn peek(&self) -> &Token {
        &self.tokens[self.index.min(self.tokens.len() - 1)]
    }
    fn line(&self) -> usize {
        self.peek().line
    }
    fn take(&mut self) -> Token {
        let token = self.peek().clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }
    fn at_punct(&self, punct: &str) -> bool {
        matches!(&self.peek().kind, Tok::Punct(op) if op == punct)
    }
    fn at_ident(&self, name: &str) -> bool {
        matches!(&self.peek().kind, Tok::Ident(word) if word == name)
    }
    fn eat_punct(&mut self, punct: &str) -> bool {
        if self.at_punct(punct) {
            self.take();
            true
        } else {
            false
        }
    }
    fn eat_ident(&mut self, name: &str) -> bool {
        if self.at_ident(name) {
            self.take();
            true
        } else {
            false
        }
    }
    fn expect_punct(&mut self, punct: &str) -> std::result::Result<Token, String> {
        if self.at_punct(punct) {
            Ok(self.take())
        } else {
            Err(format!(
                "line {}:{}: expected `{punct}`, found {:?}",
                self.peek().line,
                self.peek().column,
                self.peek().kind
            ))
        }
    }
    fn expect_ident(&mut self) -> std::result::Result<String, String> {
        match self.take() {
            Token {
                kind: Tok::Ident(name),
                ..
            } if !is_reserved(&name) => Ok(name),
            other => Err(format!(
                "line {}:{}: expected identifier, found {:?}",
                other.line, other.column, other.kind
            )),
        }
    }
    fn parse_program(&mut self) -> std::result::Result<Vec<Stmt>, String> {
        let mut statements = Vec::new();
        while !matches!(self.peek().kind, Tok::Eof) {
            statements.push(self.parse_statement()?);
        }
        Ok(statements)
    }
    fn parse_block(&mut self) -> std::result::Result<Vec<Stmt>, String> {
        self.expect_punct("{")?;
        let mut statements = Vec::new();
        while !self.at_punct("}") {
            if matches!(self.peek().kind, Tok::Eof) {
                return Err(format!("line {}: unterminated block", self.line()));
            }
            statements.push(self.parse_statement()?);
        }
        self.expect_punct("}")?;
        Ok(statements)
    }
    fn parse_statement(&mut self) -> std::result::Result<Stmt, String> {
        self.nested(|parser| parser.parse_statement_step())
    }
    fn parse_statement_step(&mut self) -> std::result::Result<Stmt, String> {
        if self.eat_punct(";") {
            return Ok(Stmt::Empty);
        }
        if self.at_punct("{") {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        if self.eat_ident("var") || self.eat_ident("let") || self.eat_ident("const") {
            let constant = matches!(
                self.tokens.get(self.index.saturating_sub(1)).map(|t| &t.kind),
                Some(Tok::Ident(word)) if word == "const"
            );
            let mut declarations = Vec::new();
            loop {
                let name = self.expect_ident()?;
                let value = if self.eat_punct("=") {
                    Some(self.parse_expression()?)
                } else {
                    None
                };
                declarations.push((name, value));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.eat_punct(";");
            return Ok(Stmt::Var(declarations, constant));
        }
        if self.eat_ident("return") {
            let (line, column) = (self.tokens[self.index - 1].line, self.tokens[self.index - 1].column);
            if self.at_punct(";") {
                self.take();
                return Ok(Stmt::Return(None, (line, column)));
            }
            if self.at_punct("}") || matches!(self.peek().kind, Tok::Eof) || self.line() > line {
                return Ok(Stmt::Return(None, (line, column)));
            }
            let value = self.parse_expression()?;
            self.eat_punct(";");
            return Ok(Stmt::Return(Some(value), (line, column)));
        }
        if self.eat_ident("if") {
            self.expect_punct("(")?;
            let condition = self.parse_expression()?;
            self.expect_punct(")")?;
            let then = Box::new(self.parse_statement()?);
            let otherwise = if self.eat_ident("else") {
                Some(Box::new(self.parse_statement()?))
            } else {
                None
            };
            return Ok(Stmt::If(condition, then, otherwise));
        }
        if self.eat_ident("for") {
            self.expect_punct("(")?;
            if self.eat_ident("const") || self.eat_ident("let") || self.eat_ident("var") {
                let name = self.expect_ident()?;
                if self.eat_ident("of") {
                    let iterable = self.parse_expression()?;
                    self.expect_punct(")")?;
                    let body = Box::new(self.parse_statement()?);
                    return Ok(Stmt::ForOf {
                        name,
                        iterable,
                        body,
                    });
                }
                // C-style `for (let i = 0; ...)`.
                let value = if self.eat_punct("=") {
                    Some(self.parse_expression()?)
                } else {
                    None
                };
                let mut declarations = vec![(name, value)];
                while self.eat_punct(",") {
                    let next = self.expect_ident()?;
                    let value = if self.eat_punct("=") {
                        Some(self.parse_expression()?)
                    } else {
                        None
                    };
                    declarations.push((next, value));
                }
                self.expect_punct(";")?;
                let condition = if self.at_punct(";") {
                    None
                } else {
                    Some(self.parse_expression()?)
                };
                self.expect_punct(";")?;
                let post = if self.at_punct(")") {
                    None
                } else {
                    Some(self.parse_expression()?)
                };
                self.expect_punct(")")?;
                let body = Box::new(self.parse_statement()?);
                return Ok(Stmt::For {
                    init: Some(Box::new(Stmt::Var(declarations, false))),
                    condition,
                    post,
                    body,
                });
            }
            let init = if self.at_punct(";") {
                None
            } else {
                Some(Box::new(Stmt::Expr(self.parse_expression()?)))
            };
            self.expect_punct(";")?;
            let condition = if self.at_punct(";") {
                None
            } else {
                Some(self.parse_expression()?)
            };
            self.expect_punct(";")?;
            let post = if self.at_punct(")") {
                None
            } else {
                Some(self.parse_expression()?)
            };
            self.expect_punct(")")?;
            let body = Box::new(self.parse_statement()?);
            return Ok(Stmt::For {
                init,
                condition,
                post,
                body,
            });
        }
        if self.eat_ident("while") {
            self.expect_punct("(")?;
            let condition = self.parse_expression()?;
            self.expect_punct(")")?;
            let body = Box::new(self.parse_statement()?);
            return Ok(Stmt::While(condition, body));
        }
        if self.eat_ident("break") {
            self.eat_punct(";");
            return Ok(Stmt::Break);
        }
        if self.eat_ident("continue") {
            self.eat_punct(";");
            return Ok(Stmt::Continue);
        }
        if self.eat_ident("function") {
            let name = self.expect_ident()?;
            self.expect_punct("(")?;
            let mut params = Vec::new();
            if !self.at_punct(")") {
                loop {
                    params.push(self.expect_ident()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
            }
            self.expect_punct(")")?;
            let body = self.parse_block()?;
            return Ok(Stmt::Function { name, params, body });
        }
        let expression = self.parse_expression()?;
        self.eat_punct(";");
        Ok(Stmt::Expr(expression))
    }
    fn parse_expression(&mut self) -> std::result::Result<Expr, String> {
        self.parse_assignment()
    }
    fn parse_assignment(&mut self) -> std::result::Result<Expr, String> {
        self.nested(|parser| parser.parse_assignment_step())
    }
    fn parse_assignment_step(&mut self) -> std::result::Result<Expr, String> {
        let left = self.parse_conditional()?;
        let left_height = self.height;
        let token = self.peek().clone();
        if let Tok::Punct(op) = &token.kind
            && matches!(op.as_str(), "=" | "+=" | "-=" | "*=" | "/=")
        {
            self.take();
            if !matches!(
                left,
                Expr::Ident(..) | Expr::Member(..) | Expr::Index(..)
            ) {
                return Err(format!(
                    "line {}:{}: assignment target must be a variable or property",
                    token.line, token.column
                ));
            }
            let value = self.parse_assignment()?;
            self.grow(left_height.max(self.height))?;
            return Ok(Expr::Assign(
                op.clone(),
                Box::new(left),
                Box::new(value),
                (token.line, token.column),
            ));
        }
        Ok(left)
    }
    fn parse_conditional(&mut self) -> std::result::Result<Expr, String> {
        let condition = self.parse_binary(0)?;
        if self.eat_punct("?") {
            let mut height = self.height;
            let then = self.parse_assignment()?;
            height = height.max(self.height);
            self.expect_punct(":")?;
            let otherwise = self.parse_assignment()?;
            self.grow(height.max(self.height))?;
            return Ok(Expr::Conditional(
                Box::new(condition),
                Box::new(then),
                Box::new(otherwise),
            ));
        }
        Ok(condition)
    }
    fn binary_precedence(op: &str) -> Option<(u8, bool)> {
        // (precedence, right associative)
        Some(match op {
            "||" => (1, false),
            "&&" => (2, false),
            "==" | "!=" | "===" | "!==" => (3, false),
            "<" | "<=" | ">" | ">=" => (4, false),
            "+" | "-" => (5, false),
            "*" | "/" | "%" => (6, false),
            "**" => (7, true),
            _ => return None,
        })
    }
    fn parse_binary(&mut self, min_precedence: u8) -> std::result::Result<Expr, String> {
        self.nested(|parser| parser.parse_binary_step(min_precedence))
    }
    fn parse_binary_step(&mut self, min_precedence: u8) -> std::result::Result<Expr, String> {
        let mut left = self.parse_unary()?;
        loop {
            let token = self.peek().clone();
            let Tok::Punct(op) = &token.kind else {
                break;
            };
            let Some((precedence, right_assoc)) = Self::binary_precedence(op) else {
                break;
            };
            if precedence < min_precedence {
                break;
            }
            self.take();
            let next_min = if right_assoc {
                precedence
            } else {
                precedence + 1
            };
            let left_height = self.height;
            let right = self.parse_binary(next_min)?;
            self.grow(left_height.max(self.height))?;
            left = Expr::Binary(
                op.clone(),
                Box::new(left),
                Box::new(right),
                (token.line, token.column),
            );
        }
        Ok(left)
    }
    fn parse_unary(&mut self) -> std::result::Result<Expr, String> {
        self.nested(|parser| parser.parse_unary_step())
    }
    fn parse_unary_step(&mut self) -> std::result::Result<Expr, String> {
        let token = self.peek().clone();
        if let Tok::Punct(op) = &token.kind {
            if matches!(op.as_str(), "!" | "-" | "+") {
                self.take();
                let value = self.parse_unary()?;
                self.grow(self.height)?;
                return Ok(Expr::Unary(
                    op.clone(),
                    Box::new(value),
                    (token.line, token.column),
                ));
            }
            if matches!(op.as_str(), "++" | "--") {
                self.take();
                let target = self.parse_unary()?;
                if !matches!(
                    target,
                    Expr::Ident(..) | Expr::Member(..) | Expr::Index(..)
                ) {
                    return Err(format!(
                        "line {}:{}: update target must be a variable or property",
                        token.line, token.column
                    ));
                }
                self.grow(self.height)?;
                return Ok(Expr::Update(
                    op.clone(),
                    true,
                    Box::new(target),
                    (token.line, token.column),
                ));
            }
        }
        self.parse_postfix()
    }
    fn parse_postfix(&mut self) -> std::result::Result<Expr, String> {
        let mut expression = self.parse_primary()?;
        loop {
            let token = self.peek().clone();
            if self.eat_punct(".") {
                let name = match self.take() {
                    Token {
                        kind: Tok::Ident(name),
                        ..
                    } => name,
                    other => {
                        return Err(format!(
                            "line {}:{}: expected property name, found {:?}",
                            other.line, other.column, other.kind
                        ));
                    }
                };
                if matches!(name.as_str(), "__proto__" | "constructor" | "prototype") {
                    return Err(format!(
                        "line {}:{}: forbidden property `{name}`",
                        token.line, token.column
                    ));
                }
                self.grow(self.height)?;
                expression = Expr::Member(
                    Box::new(expression),
                    name,
                    (token.line, token.column),
                );
            } else if self.eat_punct("[") {
                let object_height = self.height;
                let index = self.parse_expression()?;
                self.grow(object_height.max(self.height))?;
                self.expect_punct("]")?;
                expression = Expr::Index(
                    Box::new(expression),
                    Box::new(index),
                    (token.line, token.column),
                );
            } else if self.eat_punct("(") {
                let mut args = Vec::new();
                let mut height = self.height;
                if !self.at_punct(")") {
                    loop {
                        args.push(self.parse_expression()?);
                        height = height.max(self.height);
                        if !self.eat_punct(",") {
                            break;
                        }
                    }
                }
                self.expect_punct(")")?;
                self.grow(height)?;
                expression = Expr::Call(
                    Box::new(expression),
                    args,
                    (token.line, token.column),
                );
            } else if let Tok::Punct(op) = &token.kind
                && matches!(op.as_str(), "++" | "--")
            {
                self.take();
                if !matches!(
                    expression,
                    Expr::Ident(..) | Expr::Member(..) | Expr::Index(..)
                ) {
                    return Err(format!(
                        "line {}:{}: update target must be a variable or property",
                        token.line, token.column
                    ));
                }
                self.grow(self.height)?;
                expression = Expr::Update(
                    op.clone(),
                    false,
                    Box::new(expression),
                    (token.line, token.column),
                );
            } else {
                break;
            }
        }
        Ok(expression)
    }
    fn parse_primary(&mut self) -> std::result::Result<Expr, String> {
        let token = self.take();
        self.height = 1;
        match token.kind {
            Tok::Number(number) => Ok(Expr::Number(number)),
            Tok::String(text) => Ok(Expr::String(text)),
            Tok::Ident(name) if name == "true" => Ok(Expr::Bool(true)),
            Tok::Ident(name) if name == "false" => Ok(Expr::Bool(false)),
            Tok::Ident(name) if name == "null" || name == "undefined" => Ok(Expr::Null),
            Tok::Ident(name) if is_reserved(&name) => Err(format!(
                "line {}:{}: unsupported keyword `{name}`",
                token.line, token.column
            )),
            Tok::Ident(name) => Ok(Expr::Ident(name, (token.line, token.column))),
            Tok::Punct(op) if op == "(" => {
                let expression = self.parse_expression()?;
                self.expect_punct(")")?;
                Ok(expression)
            }
            Tok::Punct(op) if op == "[" => {
                let mut items = Vec::new();
                let mut height = 0;
                while !self.at_punct("]") {
                    if self.eat_punct(",") {
                        items.push(Expr::Null);
                        continue;
                    }
                    items.push(self.parse_expression()?);
                    height = height.max(self.height);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct("]")?;
                self.grow(height)?;
                Ok(Expr::Array(items))
            }
            Tok::Punct(op) if op == "{" => {
                let mut entries = Vec::new();
                let mut height = 0;
                while !self.at_punct("}") {
                    let key = match self.take() {
                        Token {
                            kind: Tok::Ident(name),
                            ..
                        } => name,
                        Token {
                            kind: Tok::String(text),
                            ..
                        } => text,
                        other => {
                            return Err(format!(
                                "line {}:{}: expected object key, found {:?}",
                                other.line, other.column, other.kind
                            ));
                        }
                    };
                    if matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
                        return Err(format!(
                            "line {}:{}: forbidden object key `{key}`",
                            token.line, token.column
                        ));
                    }
                    self.expect_punct(":")?;
                    let value = self.parse_expression()?;
                    height = height.max(self.height);
                    entries.push((key, value));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct("}")?;
                self.grow(height)?;
                Ok(Expr::Object(entries))
            }
            other => Err(format!(
                "line {}:{}: unexpected token {:?}",
                token.line, token.column, other
            )),
        }
    }
}

fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "function"
            | "return"
            | "var"
            | "let"
            | "const"
            | "if"
            | "else"
            | "for"
            | "while"
            | "break"
            | "continue"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "new"
            | "class"
            | "this"
            | "delete"
            | "typeof"
            | "void"
            | "switch"
            | "case"
            | "default"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "import"
            | "export"
            | "await"
            | "async"
            | "yield"
            | "in"
            | "of"
            | "instanceof"
    )
}

// ---------------------------------------------------------------------------
// Values, environment and evaluator
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum JsVal {
    Number(f64),
    String(String),
    Bool(bool),
    Null,
    Array(Rc<RefCell<Vec<JsVal>>>),
    Object(Rc<RefCell<BTreeMap<String, JsVal>>>),
}

impl std::fmt::Debug for JsVal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsVal::Number(value) => write!(formatter, "{value}"),
            JsVal::String(value) => write!(formatter, "{value:?}"),
            JsVal::Bool(value) => write!(formatter, "{value}"),
            JsVal::Null => write!(formatter, "null"),
            JsVal::Array(items) => write!(formatter, "{:?}", items.borrow()),
            JsVal::Object(map) => write!(formatter, "{:?}", map.borrow()),
        }
    }
}

fn json_to_val(value: &Value) -> JsVal {
    match value {
        Value::Null => JsVal::Null,
        Value::Bool(value) => JsVal::Bool(*value),
        Value::Number(number) => JsVal::Number(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => JsVal::String(text.clone()),
        Value::Array(items) => JsVal::Array(Rc::new(RefCell::new(
            items.iter().map(json_to_val).collect(),
        ))),
        Value::Object(map) => JsVal::Object(Rc::new(RefCell::new(
            map.iter()
                .map(|(key, value)| (key.clone(), json_to_val(value)))
                .collect(),
        ))),
    }
}

/// Convert a value for emission. `budget` is the remaining output size: a small
/// array that repeats a nested array can otherwise expand without bound.
fn val_to_json(value: &JsVal, depth: usize, budget: &mut usize) -> Result<Value> {
    let size = match value {
        JsVal::String(text) => text.len() + 1,
        JsVal::Object(map) => map.borrow().keys().map(String::len).sum::<usize>() + 1,
        _ => 1,
    };
    *budget = budget.checked_sub(size).ok_or_else(|| {
        invalid(
            "GENERATOR_LIMIT",
            format!("Generator limit: output exceeds {MAX_OUTPUT_BYTES} bytes"),
        )
    })?;
    if depth > 32 {
        return Err(invalid("GENERATOR_LIMIT", "Generator value nesting is too deep"));
    }
    Ok(match value {
        JsVal::Number(number) => {
            if !number.is_finite() {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    "Generator produced a non-finite number",
                ));
            }
            json!(number)
        }
        JsVal::String(text) => json!(text),
        JsVal::Bool(value) => json!(value),
        JsVal::Null => Value::Null,
        JsVal::Array(items) => {
            if items.borrow().len() > MAX_ARRAY_LEN {
                return Err(invalid("GENERATOR_LIMIT", "Generator array is too large"));
            }
            let mut output = Vec::new();
            for item in items.borrow().iter() {
                output.push(val_to_json(item, depth + 1, budget)?);
            }
            Value::Array(output)
        }
        JsVal::Object(map) => {
            if map.borrow().len() > MAX_OBJECT_KEYS {
                return Err(invalid(
                    "GENERATOR_LIMIT",
                    "Generator object has too many keys",
                ));
            }
            let mut output = Map::new();
            for (key, item) in map.borrow().iter() {
                output.insert(key.clone(), val_to_json(item, depth + 1, budget)?);
            }
            Value::Object(output)
        }
    })
}

/// Bytes one stored value adds to its container.
fn value_cost(value: &JsVal) -> usize {
    std::mem::size_of::<JsVal>()
        + match value {
            JsVal::String(text) => text.len(),
            _ => 0,
        }
}

fn kind_name(value: &JsVal) -> &'static str {
    match value {
        JsVal::Number(_) => "a number",
        JsVal::String(_) => "a string",
        JsVal::Bool(_) => "a boolean",
        JsVal::Null => "null",
        JsVal::Array(_) => "an array",
        JsVal::Object(_) => "an object",
    }
}

/// Whether a value can be written out in full: no cycles, bounded size. `sort`
/// compares arrays and objects by their written form.
fn printable(value: &JsVal, depth: usize, budget: &mut usize) -> bool {
    if depth > 32 || *budget == 0 {
        return false;
    }
    *budget -= 1;
    match value {
        JsVal::Array(items) => items
            .borrow()
            .iter()
            .all(|item| printable(item, depth + 1, budget)),
        JsVal::Object(map) => map
            .borrow()
            .values()
            .all(|item| printable(item, depth + 1, budget)),
        _ => true,
    }
}

#[derive(Clone)]
struct Emitted {
    value: Value,
    position: (usize, usize),
}

#[derive(Clone)]
struct FunctionDef {
    params: Vec<String>,
    body: Vec<Stmt>,
}

enum Flow {
    Normal,
    Return(JsVal),
    Break,
    Continue,
}

struct Runtime {
    cancel: Option<CancelCheck>,
    generator: Generator,
    steps: u64,
    started: Instant,
    stack: Vec<BTreeMap<String, (JsVal, bool)>>,
    functions: BTreeMap<String, FunctionDef>,
    call_depth: usize,
    eval_depth: usize,
    memory: usize,
    output_budget: usize,
    /// Every array and object created by this evaluation. Holding them here
    /// lets `Drop` release long chains and cycles without recursion.
    heap: Vec<JsVal>,
    emitted: Vec<Emitted>,
    emitted_keys: BTreeSet<String>,
    output: JsVal,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Each child is still referenced by `heap`, so clearing a container
        // never frees another container recursively.
        for value in &self.heap {
            match value {
                JsVal::Array(items) => {
                    if let Ok(mut items) = items.try_borrow_mut() {
                        items.clear();
                    }
                }
                JsVal::Object(map) => {
                    if let Ok(mut map) = map.try_borrow_mut() {
                        map.clear();
                    }
                }
                _ => {}
            }
        }
    }
}

impl Runtime {
    fn new(generator: &Generator, cancel: Option<CancelCheck>) -> Self {
        Self {
            cancel,
            generator: generator.clone(),
            steps: 0,
            started: Instant::now(),
            stack: vec![BTreeMap::new()],
            functions: BTreeMap::new(),
            call_depth: 0,
            eval_depth: 0,
            memory: 0,
            output_budget: MAX_OUTPUT_BYTES,
            heap: Vec::new(),
            emitted: Vec::new(),
            emitted_keys: BTreeSet::new(),
            output: JsVal::Null,
        }
    }
    fn tick(&mut self, position: (usize, usize)) -> Result<()> {
        if let Some(cancel) = &self.cancel
            && cancel()
        {
            return Err(invalid("GENERATOR_CANCELLED", "Generator evaluation was cancelled")
                .with_details(json!({
                    "cancelled": true,
                    "line": position.0,
                    "column": position.1
                })));
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(self.limit_error(position, format!("exceeded {MAX_STEPS} evaluation steps")));
        }
        if self.steps % 256 == 0
            && self.started.elapsed() > Duration::from_millis(MAX_WALL_TIME_MS)
        {
            return Err(self.limit_error(
                position,
                format!("exceeded {MAX_WALL_TIME_MS} ms wall time"),
            ));
        }
        Ok(())
    }
    fn limit_error(&self, position: (usize, usize), message: String) -> Error {
        invalid("GENERATOR_LIMIT", format!("Generator limit: {message}"))
            .with_details(json!({"line":position.0,"column":position.1}))
    }
    /// Count allocated bytes. The total only grows, which also bounds garbage.
    fn charge(&mut self, bytes: usize, position: (usize, usize)) -> Result<()> {
        self.memory = self.memory.saturating_add(bytes);
        if self.memory > MAX_MEMORY_BYTES {
            return Err(self.limit_error(
                position,
                format!("used more than {} MB of memory", MAX_MEMORY_BYTES / (1024 * 1024)),
            ));
        }
        Ok(())
    }
    fn array(&mut self, values: Vec<JsVal>, position: (usize, usize)) -> Result<JsVal> {
        let cost = 64 + values.iter().map(value_cost).sum::<usize>();
        self.charge(cost, position)?;
        let value = JsVal::Array(Rc::new(RefCell::new(values)));
        self.heap.push(value.clone());
        Ok(value)
    }
    fn object(
        &mut self,
        map: BTreeMap<String, JsVal>,
        position: (usize, usize),
    ) -> Result<JsVal> {
        let cost = 512 + map.iter().map(|(key, item)| 32 + key.len() + value_cost(item)).sum::<usize>();
        self.charge(cost, position)?;
        let value = JsVal::Object(Rc::new(RefCell::new(map)));
        self.heap.push(value.clone());
        Ok(value)
    }
    fn deeper(&mut self, position: (usize, usize)) -> Result<()> {
        if self.eval_depth >= MAX_EVAL_DEPTH {
            return Err(self.limit_error(position, "evaluation is nested too deeply".into()));
        }
        self.eval_depth += 1;
        Ok(())
    }
    fn hoist(&mut self, statements: &[Stmt]) {
        for statement in statements {
            if let Stmt::Function { name, params, body } = statement {
                self.functions.insert(
                    name.clone(),
                    FunctionDef {
                        params: params.clone(),
                        body: body.clone(),
                    },
                );
            }
        }
    }
    fn run_program(&mut self, program: &[Stmt], inputs: JsVal) -> Result<()> {
        self.hoist(program);
        if !self.functions.contains_key("generate") {
            return Err(invalid(
                "GENERATOR_SYNTAX",
                "Generator source must declare `function generate(inputs)`",
            ));
        }
        let result = self.call_user("generate", vec![inputs], (1, 1))?;
        self.output = result;
        Ok(())
    }
    fn lookup(&self, name: &str, position: (usize, usize)) -> Result<JsVal> {
        for frame in self.stack.iter().rev() {
            if let Some((value, _)) = frame.get(name) {
                return Ok(value.clone());
            }
        }
        Err(invalid(
            "GENERATOR_ERROR",
            format!("Unknown identifier `{name}`"),
        )
        .with_details(json!({"line":position.0,"column":position.1})))
    }
    fn declare(&mut self, name: &str, value: JsVal, constant: bool) -> Result<()> {
        let frame = self
            .stack
            .last_mut()
            .expect("runtime always has a scope frame");
        if frame.contains_key(name) {
            return Err(invalid(
                "GENERATOR_ERROR",
                format!("Identifier `{name}` is already declared in this scope"),
            ));
        }
        if frame.len() >= MAX_OBJECT_KEYS {
            return Err(invalid(
                "GENERATOR_LIMIT",
                "Generator declared too many local variables",
            ));
        }
        frame.insert(name.to_owned(), (value, constant));
        Ok(())
    }
    fn assign_var(&mut self, name: &str, value: JsVal, position: (usize, usize)) -> Result<()> {
        for frame in self.stack.iter_mut().rev() {
            if let Some((slot, constant)) = frame.get_mut(name) {
                if *constant {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        format!("Cannot assign to const `{name}`"),
                    )
                    .with_details(json!({"line":position.0,"column":position.1})));
                }
                *slot = value;
                return Ok(());
            }
        }
        Err(invalid(
            "GENERATOR_ERROR",
            format!("Unknown identifier `{name}`"),
        )
        .with_details(json!({"line":position.0,"column":position.1})))
    }
    fn user_value(&mut self, value: &JsVal, position: (usize, usize)) -> Result<JsVal> {
        self.tick(position)?;
        Ok(match value {
            JsVal::Number(number) => {
                if !number.is_finite() {
                    return Err(self.limit_error(position, "non-finite number".into()));
                }
                JsVal::Number(*number)
            }
            JsVal::String(text) => {
                if text.len() > MAX_STRING_BYTES {
                    return Err(self.limit_error(position, "string is too long".into()));
                }
                self.charge(text.len(), position)?;
                JsVal::String(text.clone())
            }
            JsVal::Bool(value) => JsVal::Bool(*value),
            JsVal::Null => JsVal::Null,
            JsVal::Array(items) => {
                if items.borrow().len() > MAX_ARRAY_LEN {
                    return Err(self.limit_error(position, "array is too large".into()));
                }
                JsVal::Array(Rc::clone(items))
            }
            JsVal::Object(map) => {
                if map.borrow().len() > MAX_OBJECT_KEYS {
                    return Err(self.limit_error(position, "object has too many keys".into()));
                }
                JsVal::Object(Rc::clone(map))
            }
        })
    }
    fn call_user(
        &mut self,
        name: &str,
        args: Vec<JsVal>,
        position: (usize, usize),
    ) -> Result<JsVal> {
        let Some(function) = self.functions.get(name).cloned() else {
            return Err(invalid(
                "GENERATOR_ERROR",
                format!("Unknown function `{name}`"),
            )
            .with_details(json!({"line":position.0,"column":position.1})));
        };
        if self.call_depth >= MAX_CALL_DEPTH {
            return Err(self.limit_error(position, "call depth exceeded".into()));
        }
        if args.len() < function.params.len() {
            return Err(invalid(
                "GENERATOR_ERROR",
                format!(
                    "Function `{name}` expects {} arguments, received {}",
                    function.params.len(),
                    args.len()
                ),
            )
            .with_details(json!({"line":position.0,"column":position.1})));
        }
        self.call_depth += 1;
        self.stack.push(BTreeMap::new());
        for (index, param) in function.params.iter().enumerate() {
            let value = self.user_value(&args[index], position)?;
            self.declare(param, value, false)?;
        }
        // Functions can declare nested helper functions.
        let nested = function
            .body
            .iter()
            .filter_map(|statement| match statement {
                Stmt::Function { name, params, body } => Some((
                    name.clone(),
                    FunctionDef {
                        params: params.clone(),
                        body: body.clone(),
                    },
                )),
                _ => None,
            })
            .collect::<Vec<_>>();
        let previous = nested
            .into_iter()
            .map(|(name, definition)| {
                let old = self.functions.insert(name.clone(), definition);
                (name, old)
            })
            .collect::<Vec<_>>();
        let mut flow = Flow::Normal;
        for statement in &function.body {
            if matches!(statement, Stmt::Function { .. }) {
                continue;
            }
            flow = self.exec_stmt(statement)?;
            if !matches!(flow, Flow::Normal) {
                break;
            }
        }
        for (name, old) in previous {
            if let Some(old) = old {
                self.functions.insert(name, old);
            } else {
                self.functions.remove(&name);
            }
        }
        self.stack.pop();
        self.call_depth -= 1;
        Ok(match flow {
            Flow::Return(value) => self.user_value(&value, position)?,
            _ => JsVal::Null,
        })
    }
    fn exec_block(&mut self, statements: &[Stmt]) -> Result<Flow> {
        self.stack.push(BTreeMap::new());
        for statement in statements {
            let flow = self.exec_stmt(statement)?;
            if !matches!(flow, Flow::Normal) {
                self.stack.pop();
                return Ok(flow);
            }
        }
        self.stack.pop();
        Ok(Flow::Normal)
    }
    fn exec_stmt(&mut self, statement: &Stmt) -> Result<Flow> {
        self.deeper((1, 1))?;
        let flow = self.exec_stmt_step(statement);
        self.eval_depth -= 1;
        flow
    }
    fn exec_stmt_step(&mut self, statement: &Stmt) -> Result<Flow> {
        match statement {
            Stmt::Empty => Ok(Flow::Normal),
            Stmt::Function { .. } => {
                // Function declarations are hoisted at block/program entry.
                if let Stmt::Function { name, params, body } = statement {
                    self.functions.insert(
                        name.clone(),
                        FunctionDef {
                            params: params.clone(),
                            body: body.clone(),
                        },
                    );
                }
                Ok(Flow::Normal)
            }
            Stmt::Var(declarations, constant) => {
                for (name, expression) in declarations {
                    let value = match expression {
                        Some(expression) => self.eval_expr(expression)?,
                        None => JsVal::Null,
                    };
                    let value = self.user_value(&value, (1, 1))?;
                    self.declare(name, value, *constant)?;
                }
                Ok(Flow::Normal)
            }
            Stmt::Expr(expression) => {
                self.eval_expr(expression)?;
                Ok(Flow::Normal)
            }
            Stmt::Return(expression, position) => {
                self.tick(*position)?;
                let value = match expression {
                    Some(expression) => self.eval_expr(expression)?,
                    None => JsVal::Null,
                };
                Ok(Flow::Return(value))
            }
            Stmt::If(condition, then, otherwise) => {
                let truth = self.eval_expr(condition)?;
                if truthy(&truth) {
                    self.exec_stmt(then)
                } else if let Some(otherwise) = otherwise {
                    self.exec_stmt(otherwise)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::Block(statements) => self.exec_block(statements),
            Stmt::While(condition, body) => {
                loop {
                    self.tick((1, 1))?;
                    let value = self.eval_expr(condition)?;
                    if !truthy(&value) {
                        break;
                    }
                    match self.exec_stmt(body)? {
                        Flow::Break => break,
                        Flow::Continue | Flow::Normal => {}
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For {
                init,
                condition,
                post,
                body,
            } => {
                self.stack.push(BTreeMap::new());
                if let Some(init) = init {
                    self.exec_stmt(init)?;
                }
                loop {
                    self.tick((1, 1))?;
                    if let Some(condition) = condition {
                        let value = self.eval_expr(condition)?;
                        if !truthy(&value) {
                            break;
                        }
                    }
                    match self.exec_stmt(body)? {
                        Flow::Break => break,
                        Flow::Continue | Flow::Normal => {}
                        Flow::Return(value) => {
                            self.stack.pop();
                            return Ok(Flow::Return(value));
                        }
                    }
                    if let Some(post) = post {
                        self.eval_expr(post)?;
                    }
                }
                self.stack.pop();
                Ok(Flow::Normal)
            }
            Stmt::ForOf {
                name,
                iterable,
                body,
            } => {
                let value = self.eval_expr(iterable)?;
                let items = match value {
                    JsVal::Array(items) => items.borrow().clone(),
                    JsVal::String(text) => text
                        .chars()
                        .map(|ch| JsVal::String(ch.to_string()))
                        .collect(),
                    other => {
                        return Err(invalid(
                            "GENERATOR_ERROR",
                            format!("for...of needs an array or string, found {}", kind_name(&other)),
                        ));
                    }
                };
                if items.len() > MAX_ARRAY_LEN {
                    return Err(self.limit_error((1, 1), "array is too large".into()));
                }
                self.charge(items.iter().map(value_cost).sum(), (1, 1))?;
                self.stack.push(BTreeMap::new());
                for item in items {
                    self.tick((1, 1))?;
                    self.declare(name, item, false)?;
                    match self.exec_stmt(body)? {
                        Flow::Break => break,
                        Flow::Continue | Flow::Normal => {}
                        Flow::Return(value) => {
                            self.stack.pop();
                            return Ok(Flow::Return(value));
                        }
                    }
                    self.stack.pop();
                    self.stack.push(BTreeMap::new());
                }
                self.stack.pop();
                Ok(Flow::Normal)
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
        }
    }
    fn eval_expr(&mut self, expression: &Expr) -> Result<JsVal> {
        let position = match expression {
            Expr::Ident(_, position)
            | Expr::Member(_, _, position)
            | Expr::Index(_, _, position)
            | Expr::Call(_, _, position)
            | Expr::Binary(_, _, _, position)
            | Expr::Unary(_, _, position)
            | Expr::Assign(_, _, _, position)
            | Expr::Update(_, _, _, position) => *position,
            _ => (1, 1),
        };
        self.tick(position)?;
        self.deeper(position)?;
        let value = self.eval_expr_step(expression, position);
        self.eval_depth -= 1;
        value
    }
    fn eval_expr_step(&mut self, expression: &Expr, position: (usize, usize)) -> Result<JsVal> {
        match expression {
            Expr::Number(number) => Ok(JsVal::Number(*number)),
            Expr::String(text) => Ok(JsVal::String(text.clone())),
            Expr::Bool(value) => Ok(JsVal::Bool(*value)),
            Expr::Null => Ok(JsVal::Null),
            Expr::Ident(name, position) => self.lookup(name, *position),
            Expr::Array(items) => {
                if items.len() > MAX_ARRAY_LEN {
                    return Err(self.limit_error(position, "array is too large".into()));
                }
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    let value = self.eval_expr(item)?;
                    values.push(self.user_value(&value, position)?);
                }
                self.array(values, position)
            }
            Expr::Object(entries) => {
                if entries.len() > MAX_OBJECT_KEYS {
                    return Err(self.limit_error(position, "object has too many keys".into()));
                }
                let mut map = BTreeMap::new();
                for (key, expression) in entries {
                    let value = self.eval_expr(expression)?;
                    map.insert(key.clone(), self.user_value(&value, position)?);
                }
                self.object(map, position)
            }
            Expr::Member(object, name, position) => {
                if let Expr::Ident(receiver, _) = object.as_ref()
                    && receiver == "Math"
                {
                    return self.math_constant(name, *position);
                }
                let object = self.eval_expr(object)?;
                self.get_member(&object, name, *position)
            }
            Expr::Index(object, index, position) => {
                let object = self.eval_expr(object)?;
                let index = self.eval_expr(index)?;
                match (&object, &index) {
                    (JsVal::Array(items), JsVal::Number(number)) => {
                        if number.fract() != 0.0 || *number < 0.0 {
                            return Ok(JsVal::Null);
                        }
                        let index = *number as usize;
                        let items = items.borrow();
                        Ok(items.get(index).cloned().unwrap_or(JsVal::Null))
                    }
                    (JsVal::Object(map), JsVal::String(key)) => {
                        let map = map.borrow();
                        Ok(map.get(key).cloned().unwrap_or(JsVal::Null))
                    }
                    _ => Err(invalid(
                        "GENERATOR_ERROR",
                        "Unsupported index access",
                    )
                    .with_details(json!({"line":position.0,"column":position.1}))),
                }
            }
            Expr::Unary(op, value, position) => {
                let value = self.eval_expr(value)?;
                match op.as_str() {
                    "!" => Ok(JsVal::Bool(!truthy(&value))),
                    "-" => match value {
                        JsVal::Number(number) => Ok(JsVal::Number(-number)),
                        _ => Err(invalid("GENERATOR_ERROR", "Unary minus needs a number")
                            .with_details(json!({"line":position.0,"column":position.1}))),
                    },
                    "+" => match value {
                        JsVal::Number(number) => Ok(JsVal::Number(number)),
                        _ => Err(invalid("GENERATOR_ERROR", "Unary plus needs a number")
                            .with_details(json!({"line":position.0,"column":position.1}))),
                    },
                    _ => unreachable!("parser only emits known unary operators"),
                }
            }
            Expr::Binary(op, left, right, position) => {
                if op == "&&" {
                    let left = self.eval_expr(left)?;
                    return if truthy(&left) {
                        self.eval_expr(right)
                    } else {
                        Ok(left)
                    };
                }
                if op == "||" {
                    let left = self.eval_expr(left)?;
                    return if truthy(&left) {
                        Ok(left)
                    } else {
                        self.eval_expr(right)
                    };
                }
                let left = self.eval_expr(left)?;
                let right = self.eval_expr(right)?;
                binary(*position, op, left, right)
            }
            Expr::Conditional(condition, then, otherwise) => {
                let condition = self.eval_expr(condition)?;
                if truthy(&condition) {
                    self.eval_expr(then)
                } else {
                    self.eval_expr(otherwise)
                }
            }
            Expr::Assign(op, target, value, position) => {
                let value = self.eval_expr(value)?;
                let value = match op.as_str() {
                    "=" => value,
                    "+=" | "-=" | "*=" | "/=" => {
                        let current = self.read_target(target, *position)?;
                        let binary_op = &op[..1];
                        binary(*position, binary_op, current, value)?
                    }
                    _ => unreachable!(),
                };
                let value = self.user_value(&value, *position)?;
                self.write_target(target, value.clone(), *position)?;
                Ok(value)
            }
            Expr::Update(op, prefix, target, position) => {
                let current = self.read_target(target, *position)?;
                let JsVal::Number(number) = current else {
                    return Err(invalid("GENERATOR_ERROR", "Update needs a numeric target")
                        .with_details(json!({"line":position.0,"column":position.1})));
                };
                let next = if op == "++" { number + 1.0 } else { number - 1.0 };
                self.write_target(target, JsVal::Number(next), *position)?;
                Ok(JsVal::Number(if *prefix { next } else { number }))
            }
            Expr::Call(callee, args, position) => self.call(callee, args, *position),
        }
    }
    fn read_target(&mut self, target: &Expr, position: (usize, usize)) -> Result<JsVal> {
        match target {
            Expr::Ident(name, _) => self.lookup(name, position),
            Expr::Member(object, name, _) => {
                let object = self.eval_expr(object)?;
                self.get_member(&object, name, position)
            }
            Expr::Index(object, index, _) => {
                let object = self.eval_expr(object)?;
                let index = self.eval_expr(index)?;
                match (&object, &index) {
                    (JsVal::Array(items), JsVal::Number(number)) => {
                        let items = items.borrow();
                        Ok(items.get(*number as usize).cloned().unwrap_or(JsVal::Null))
                    }
                    (JsVal::Object(map), JsVal::String(key)) => {
                        let map = map.borrow();
                        Ok(map.get(key).cloned().unwrap_or(JsVal::Null))
                    }
                    _ => Err(invalid("GENERATOR_ERROR", "Unsupported index assignment")),
                }
            }
            _ => Err(invalid("GENERATOR_ERROR", "Unsupported assignment target")),
        }
    }
    fn write_target(
        &mut self,
        target: &Expr,
        value: JsVal,
        position: (usize, usize),
    ) -> Result<()> {
        match target {
            Expr::Ident(name, _) => self.assign_var(name, value, position),
            Expr::Member(object, name, _) => {
                let object = self.eval_expr(object)?;
                match object {
                    JsVal::Object(map) => {
                        if matches!(name.as_str(), "__proto__" | "constructor" | "prototype") {
                            return Err(invalid("GENERATOR_ERROR", format!("Forbidden property `{name}`")));
                        }
                        if map.borrow().len() >= MAX_OBJECT_KEYS && !map.borrow().contains_key(name) {
                            return Err(self.limit_error(position, "object has too many keys".into()));
                        }
                        self.charge(32 + name.len() + value_cost(&value), position)?;
                        map.borrow_mut().insert(name.clone(), value);
                        Ok(())
                    }
                    _ => Err(invalid(
                        "GENERATOR_ERROR",
                        "Only generated objects have assignable properties",
                    )
                    .with_details(json!({"line":position.0,"column":position.1}))),
                }
            }
            Expr::Index(object, index, _) => {
                let object = self.eval_expr(object)?;
                let index = self.eval_expr(index)?;
                match (&object, &index) {
                    (JsVal::Array(items), JsVal::Number(number)) => {
                        let index = *number as usize;
                        if index >= MAX_ARRAY_LEN {
                            return Err(self.limit_error(position, "array index is too large".into()));
                        }
                        let added = (index + 1).saturating_sub(items.borrow().len());
                        self.charge(
                            added * std::mem::size_of::<JsVal>() + value_cost(&value),
                            position,
                        )?;
                        let mut items = items.borrow_mut();
                        if index >= items.len() {
                            items.resize(index + 1, JsVal::Null);
                        }
                        items[index] = value;
                        Ok(())
                    }
                    (JsVal::Object(map), JsVal::String(key)) => {
                        if matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
                            return Err(invalid("GENERATOR_ERROR", format!("Forbidden property `{key}`")));
                        }
                        if map.borrow().len() >= MAX_OBJECT_KEYS && !map.borrow().contains_key(key) {
                            return Err(self.limit_error(position, "object has too many keys".into()));
                        }
                        self.charge(32 + key.len() + value_cost(&value), position)?;
                        map.borrow_mut().insert(key.clone(), value);
                        Ok(())
                    }
                    _ => Err(invalid("GENERATOR_ERROR", "Unsupported index assignment")),
                }
            }
            _ => Err(invalid("GENERATOR_ERROR", "Unsupported assignment target")),
        }
    }
    fn get_member(&mut self, object: &JsVal, name: &str, position: (usize, usize)) -> Result<JsVal> {
        match object {
            JsVal::Array(items) => match name {
                "length" => Ok(JsVal::Number(items.borrow().len() as f64)),
                "push" | "pop" | "slice" | "concat" | "reverse" | "join" | "indexOf"
                | "includes" | "at" | "sort" => {
                    self.object(
                        BTreeMap::from([(
                            "__bound_method".to_owned(),
                            JsVal::String(format!("array.{name}")),
                        )]),
                        position,
                    )
                }
                _ => Ok(JsVal::Null),
            },
            JsVal::String(text) => match name {
                "length" => Ok(JsVal::Number(text.chars().count() as f64)),
                "slice" | "toUpperCase" | "toLowerCase" | "split" | "charAt" | "startsWith"
                | "endsWith" | "substring" => self.object(
                    BTreeMap::from([(
                        "__bound_method".to_owned(),
                        JsVal::String(format!("string.{name}")),
                    )]),
                    position,
                ),
                _ => Ok(JsVal::Null),
            },
            JsVal::Object(map) => Ok(map
                .borrow()
                .get(name)
                .cloned()
                .unwrap_or(JsVal::Null)),
            _ => Err(invalid(
                "GENERATOR_ERROR",
                format!("Cannot read property `{name}` of a primitive"),
            )
            .with_details(json!({"line":position.0,"column":position.1}))),
        }
    }
    fn call(&mut self, callee: &Expr, args: &[Expr], position: (usize, usize)) -> Result<JsVal> {
        // Builtin receivers: Math.*, cad.*, array/string methods.
        if let Expr::Member(object, method, _) = callee {
            if let Expr::Ident(receiver, _) = object.as_ref() {
                match receiver.as_str() {
                    "Math" => {
                        return self.call_math(method, args, position);
                    }
                    "cad" => {
                        return self.call_cad(method, args, position);
                    }
                    _ => {}
                }
            }
            // Bound method call on an array/string/object.
            let receiver = self.eval_expr(object)?;
            if let JsVal::Object(map) = &receiver
                && let Some(JsVal::String(bound)) = map.borrow().get("__bound_method").cloned()
            {
                let values = self.eval_args(args, position)?;
                return self.call_bound_method(&bound, &receiver, values, position);
            }
            if let JsVal::Array(_) | JsVal::String(_) = &receiver {
                let method_obj = self.get_member(&receiver, method, position)?;
                if let JsVal::Object(map) = method_obj
                    && let Some(JsVal::String(bound)) = map.borrow().get("__bound_method").cloned()
                {
                    let values = self.eval_args(args, position)?;
                    return self.call_bound_method(&bound, &receiver, values, position);
                }
            }
            return Err(invalid(
                "GENERATOR_ERROR",
                format!("Unsupported method call `.{method}`"),
            )
            .with_details(json!({"line":position.0,"column":position.1})));
        }
        if let Expr::Ident(name, _) = callee {
            let values = self.eval_args(args, position)?;
            if self.functions.contains_key(name) {
                return self.call_user(name, values, position);
            }
            return Err(invalid(
                "GENERATOR_ERROR",
                format!("Unknown function `{name}`"),
            )
            .with_details(json!({"line":position.0,"column":position.1})));
        }
        Err(invalid("GENERATOR_ERROR", "Unsupported call expression")
            .with_details(json!({"line":position.0,"column":position.1})))
    }
    fn eval_args(&mut self, args: &[Expr], position: (usize, usize)) -> Result<Vec<JsVal>> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            let value = self.eval_expr(arg)?;
            values.push(self.user_value(&value, position)?);
        }
        Ok(values)
    }
    fn math_constant(&self, name: &str, position: (usize, usize)) -> Result<JsVal> {
        let value = match name {
            "PI" => std::f64::consts::PI,
            "E" => std::f64::consts::E,
            "SQRT2" => std::f64::consts::SQRT_2,
            "LN2" => std::f64::consts::LN_2,
            "LN10" => std::f64::consts::LN_10,
            "LOG2E" => std::f64::consts::LOG2_E,
            "LOG10E" => std::f64::consts::LOG10_E,
            other => {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    format!("Unsupported Math constant `{other}`"),
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
        };
        if !value.is_finite() {
            return Err(self.limit_error(position, "math result is not finite".into()));
        }
        Ok(JsVal::Number(value))
    }
    fn call_math(
        &mut self,
        method: &str,
        args: &[Expr],
        position: (usize, usize),
    ) -> Result<JsVal> {
        let values = self.eval_args(args, position)?;
        let numbers = |count: usize| -> Result<Vec<f64>> {
            if values.len() != count {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    format!("Math.{method} expects {count} argument(s)"),
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
            values
                .iter()
                .map(|value| match value {
                    JsVal::Number(number) => Ok(*number),
                    _ => Err(invalid(
                        "GENERATOR_ERROR",
                        format!("Math.{method} expects numbers"),
                    )),
                })
                .collect()
        };
        let number = match method {
            "abs" | "floor" | "ceil" | "round" | "sqrt" | "sin" | "cos" | "tan" | "asin"
            | "acos" | "atan" | "sign" | "trunc" | "log" | "exp" => {
                let values = numbers(1)?;
                match method {
                    "abs" => values[0].abs(),
                    "floor" => values[0].floor(),
                    "ceil" => values[0].ceil(),
                    "round" => values[0].round(),
                    "sqrt" => {
                        if values[0] < 0.0 {
                            return Err(invalid("GENERATOR_ERROR", "Math.sqrt of a negative number"));
                        }
                        values[0].sqrt()
                    }
                    "sin" => values[0].sin(),
                    "cos" => values[0].cos(),
                    "tan" => values[0].tan(),
                    "asin" => values[0].asin(),
                    "acos" => values[0].acos(),
                    "atan" => values[0].atan(),
                    "sign" => values[0].signum(),
                    "trunc" => values[0].trunc(),
                    "log" => values[0].ln(),
                    "exp" => values[0].exp(),
                    _ => unreachable!(),
                }
            }
            "pow" | "atan2" => {
                let values = numbers(2)?;
                if method == "pow" {
                    values[0].powf(values[1])
                } else {
                    values[0].atan2(values[1])
                }
            }
            "min" | "max" | "hypot" => {
                if values.is_empty() {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        format!("Math.{method} needs at least one argument"),
                    ));
                }
                let values = numbers(values.len())?;
                match method {
                    "min" => values.iter().copied().fold(f64::INFINITY, f64::min),
                    "max" => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    _ => values.iter().map(|v| v * v).sum::<f64>().sqrt(),
                }
            }
            "random" | "imul" | "clz32" | "fround" => {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    format!("Math.{method} is not available in the deterministic generator runtime"),
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
            other => {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    format!("Unsupported Math function `{other}`"),
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
        };
        if !number.is_finite() {
            return Err(self.limit_error(position, "math result is not finite".into()));
        }
        Ok(JsVal::Number(number))
    }
    fn call_cad(
        &mut self,
        method: &str,
        args: &[Expr],
        position: (usize, usize),
    ) -> Result<JsVal> {
        let values = self.eval_args(args, position)?;
        match method {
            "emit" | "feature" => return self.emit(values, position),
            "vector" => {
                if values.len() != 3 {
                    return Err(invalid("GENERATOR_ERROR", "cad.vector expects (x, y, z)"));
                }
                let numbers = numbers3(&values, "cad.vector")?;
                return self.array(numbers.into_iter().map(JsVal::Number).collect(), position);
            }
            "polar" => {
                if values.len() < 2 || values.len() > 3 {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        "cad.polar expects (radius, angle_deg[, center])",
                    ));
                }
                let radius = number_at(&values, 0, "cad.polar")?;
                let angle = number_at(&values, 1, "cad.polar")?.to_radians();
                let (cx, cy, cz) = if let Some(center) = values.get(2) {
                    match center {
                        JsVal::Array(items) => {
                            let items = items.borrow();
                            if items.len() < 2 || items.len() > 3 {
                                return Err(invalid(
                                    "GENERATOR_ERROR",
                                    "cad.polar center must be [x, y] or [x, y, z]",
                                ));
                            }
                            let x = match &items[0] {
                                JsVal::Number(v) => *v,
                                _ => return Err(invalid("GENERATOR_ERROR", "cad.polar center values must be numbers")),
                            };
                            let y = match &items[1] {
                                JsVal::Number(v) => *v,
                                _ => return Err(invalid("GENERATOR_ERROR", "cad.polar center values must be numbers")),
                            };
                            let z = if let Some(JsVal::Number(v)) = items.get(2) { *v } else { 0.0 };
                            (x, y, z)
                        }
                        _ => return Err(invalid("GENERATOR_ERROR", "cad.polar center must be an array")),
                    }
                } else {
                    (0.0, 0.0, 0.0)
                };
                let x = cx + radius * angle.cos();
                let y = cy + radius * angle.sin();
                return self.array(
                    vec![
                    JsVal::Number(x),
                    JsVal::Number(y),
                    JsVal::Number(cz),
                    ],
                    position,
                );
            }
            "rotate2d" => {
                if values.len() != 3 {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        "cad.rotate2d expects (point, center, angle_deg)",
                    ));
                }
                let point = two_numbers(&values[0], "cad.rotate2d point")?;
                let center = two_numbers(&values[1], "cad.rotate2d center")?;
                let angle = number_at(&values, 2, "cad.rotate2d")?.to_radians();
                let (sin, cos) = angle.sin_cos();
                let dx = point[0] - center[0];
                let dy = point[1] - center[1];
                return self.array(
                    vec![
                    JsVal::Number(center[0] + dx * cos - dy * sin),
                    JsVal::Number(center[1] + dx * sin + dy * cos),
                    ],
                    position,
                );
            }
            "scale2d" => {
                if values.len() != 3 {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        "cad.scale2d expects (point, center, factor)",
                    ));
                }
                let point = two_numbers(&values[0], "cad.scale2d point")?;
                let center = two_numbers(&values[1], "cad.scale2d center")?;
                let factor = number_at(&values, 2, "cad.scale2d")?;
                return self.array(
                    vec![
                    JsVal::Number(center[0] + (point[0] - center[0]) * factor),
                    JsVal::Number(center[1] + (point[1] - center[1]) * factor),
                    ],
                    position,
                );
            }
            "lerp" => {
                if values.len() != 3 {
                    return Err(invalid("GENERATOR_ERROR", "cad.lerp expects (a, b, t)"));
                }
                let t = number_at(&values, 2, "cad.lerp")?;
                return match (&values[0], &values[1]) {
                    (JsVal::Number(a), JsVal::Number(b)) => {
                        Ok(JsVal::Number(a + (b - a) * t))
                    }
                    (JsVal::Array(a), JsVal::Array(b)) => {
                        let a = a.borrow();
                        let b = b.borrow();
                        if a.len() != b.len() {
                            return Err(invalid("GENERATOR_ERROR", "cad.lerp arrays must have equal length"));
                        }
                        let mut result = Vec::with_capacity(a.len());
                        for (left, right) in a.iter().zip(b.iter()) {
                            match (left, right) {
                                (JsVal::Number(left), JsVal::Number(right)) => {
                                    result.push(JsVal::Number(left + (right - left) * t));
                                }
                                _ => return Err(invalid("GENERATOR_ERROR", "cad.lerp arrays must contain numbers")),
                            }
                        }
                        self.array(result, position)
                    }
                    _ => Err(invalid("GENERATOR_ERROR", "cad.lerp expects two numbers or two arrays")),
                };
            }
            other => {
                // Convenience wrapper generated from the operation registry:
                // cad.<kind>(key, params, operation?) -> cad.emit(key, kind, params, operation?).
                if registry::operation(other).is_some() && other != "generator" {
                    if values.len() < 2 || values.len() > 3 {
                        return Err(invalid(
                            "GENERATOR_ERROR",
                            format!("cad.{other} expects (key, params[, operation])"),
                        )
                        .with_details(json!({"line":position.0,"column":position.1})));
                    }
                    let mut arguments = vec![
                        values[0].clone(),
                        JsVal::String(other.to_owned()),
                        values[1].clone(),
                    ];
                    if let Some(operation) = values.get(2) {
                        arguments.push(operation.clone());
                    }
                    return self.emit(arguments, position);
                }
                return Err(invalid(
                    "GENERATOR_ERROR",
                    format!("Unsupported generator API method `cad.{other}`"),
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
        }
    }
    fn emit(&mut self, values: Vec<JsVal>, position: (usize, usize)) -> Result<JsVal> {
        if values.len() < 3 || values.len() > 4 {
            return Err(invalid(
                "GENERATOR_ERROR",
                "cad.emit expects (key, kind, params[, operation])",
            )
            .with_details(json!({"line":position.0,"column":position.1})));
        }
        let key = match &values[0] {
            JsVal::String(key) => key.clone(),
            _ => {
                return Err(invalid("GENERATOR_ERROR", "Emitted feature key must be a string")
                    .with_details(json!({"line":position.0,"column":position.1})));
            }
        };
        let kind = match &values[1] {
            JsVal::String(kind) => kind.clone(),
            _ => {
                return Err(invalid("GENERATOR_ERROR", "Emitted feature kind must be a string")
                    .with_details(json!({"line":position.0,"column":position.1})));
            }
        };
        let params = val_to_json(&values[2], 0, &mut self.output_budget)?;
        let operation = match values.get(3) {
            None | Some(JsVal::Null) => None,
            Some(JsVal::String(operation)) => Some(operation.clone()),
            Some(_) => {
                return Err(invalid(
                    "GENERATOR_ERROR",
                    "Emitted feature operation must be a string",
                )
                .with_details(json!({"line":position.0,"column":position.1})));
            }
        };
        if !self.emitted_keys.insert(key.clone()) {
            return Err(invalid(
                "GENERATOR_KEY_COLLISION",
                format!("Generated feature key `{key}` is duplicated"),
            )
            .with_details(json!({"feature":key,"line":position.0,"column":position.1})));
        }
        if self.emitted.len() >= MAX_GENERATED_FEATURES {
            return Err(self.limit_error(
                position,
                format!("emitted more than {MAX_GENERATED_FEATURES} features"),
            ));
        }
        let mut object = Map::new();
        object.insert("key".into(), json!(key));
        object.insert("kind".into(), json!(kind));
        object.insert("params".into(), params);
        if let Some(operation) = operation {
            object.insert("operation".into(), json!(operation));
        }
        let value = Value::Object(object);
        // Validate immediately so errors point at the emitting source line.
        let (validated_key, _, _, _, _) = validate_emitted_feature(&value, position, self.emitted.len())?;
        self.emitted.push(Emitted {
            value,
            position,
        });
        let mut handle = BTreeMap::new();
        handle.insert("__cad_key".into(), JsVal::String(validated_key));
        self.object(handle, position)
    }
    fn call_bound_method(
        &mut self,
        bound: &str,
        receiver: &JsVal,
        values: Vec<JsVal>,
        position: (usize, usize),
    ) -> Result<JsVal> {
        match bound {
            "array.push" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "push needs an array"));
                };
                if values.len() != 1 {
                    return Err(invalid("GENERATOR_ERROR", "push expects one value"));
                }
                if items.borrow().len() >= MAX_ARRAY_LEN {
                    return Err(self.limit_error(position, "array is too large".into()));
                }
                self.charge(value_cost(&values[0]), position)?;
                let mut items = items.borrow_mut();
                items.push(values[0].clone());
                Ok(JsVal::Number(items.len() as f64))
            }
            "array.pop" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "pop needs an array"));
                };
                Ok(items.borrow_mut().pop().unwrap_or(JsVal::Null))
            }
            "array.reverse" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "reverse needs an array"));
                };
                items.borrow_mut().reverse();
                Ok(JsVal::Array(Rc::clone(items)))
            }
            "array.slice" | "array.concat" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "array method needs an array"));
                };
                let base = items.borrow().clone();
                let mut result = if bound == "array.slice" {
                    let len = base.len() as i64;
                    let start = normalize_index(
                        values.first().map(|v| as_number(v)).transpose()?.unwrap_or(0.0),
                        len,
                    );
                    let end = normalize_index(
                        values.get(1).map(|v| as_number(v)).transpose()?.unwrap_or(len as f64),
                        len,
                    );
                    if start >= end {
                        Vec::new()
                    } else {
                        base[start as usize..end as usize].to_vec()
                    }
                } else {
                    base
                };
                if bound == "array.concat" {
                    for value in values {
                        match value {
                            JsVal::Array(extra) => {
                                let extra = extra.borrow();
                                if result.len() + extra.len() > MAX_ARRAY_LEN {
                                    return Err(self.limit_error(position, "array is too large".into()));
                                }
                                result.extend(extra.iter().cloned());
                            }
                            other => result.push(other),
                        }
                    }
                }
                self.array(result, position)
            }
            "array.indexOf" | "array.includes" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "array method needs an array"));
                };
                let items = items.borrow();
                let len = items.len() as i64;
                let Some(search) = values.first() else {
                    return Ok(if bound == "array.includes" {
                        JsVal::Bool(false)
                    } else {
                        JsVal::Number(-1.0)
                    });
                };
                let from = match values.get(1) {
                    Some(value) => as_number(value)?,
                    None => 0.0,
                };
                let start = normalize_index(from, len);
                let found = if start < len {
                    items[start as usize..]
                        .iter()
                        .position(|item| strict_equal(item, search))
                } else {
                    None
                };
                return Ok(if bound == "array.includes" {
                    JsVal::Bool(found.is_some())
                } else {
                    JsVal::Number(found.map(|index| (start as usize + index) as f64).unwrap_or(-1.0))
                });
            }
            "array.at" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "at needs an array"));
                };
                let items = items.borrow();
                let index = match values.first() {
                    Some(value) => {
                        let value = as_number(value)?;
                        if value.is_finite() { value.trunc() as i64 } else { 0 }
                    }
                    None => 0,
                };
                let len = items.len() as i64;
                let index = if index < 0 { len + index } else { index };
                if index < 0 || index >= len {
                    return Ok(JsVal::Null);
                }
                return Ok(items[index as usize].clone());
            }
            "array.sort" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "sort needs an array"));
                };
                if !values.is_empty() {
                    return Err(invalid(
                        "GENERATOR_ERROR",
                        "sort does not accept a comparator in the deterministic generator runtime",
                    ));
                }
                let mut sorted = items.borrow().clone();
                let mut budget = MAX_SORT_NODES;
                if !sorted.iter().all(|item| printable(item, 0, &mut budget)) {
                    return Err(self.limit_error(position, "sorted values are too large or nested".into()));
                }
                sorted.sort_by(compare_values);
                *items.borrow_mut() = sorted;
                return Ok(JsVal::Array(Rc::clone(items)));
            }
            "array.join" => {
                let JsVal::Array(items) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "join needs an array"));
                };
                let separator = match values.first() {
                    Some(JsVal::String(text)) => text.clone(),
                    None => ",".into(),
                    _ => return Err(invalid("GENERATOR_ERROR", "join separator must be a string")),
                };
                let items = items.borrow();
                let mut parts = Vec::new();
                for item in items.iter() {
                    parts.push(match item {
                        JsVal::Number(number) => number.to_string(),
                        JsVal::String(text) => text.clone(),
                        JsVal::Bool(value) => value.to_string(),
                        JsVal::Null => String::new(),
                        _ => return Err(invalid("GENERATOR_ERROR", "join needs primitive array items")),
                    });
                }
                let text = parts.join(&separator);
                if text.len() > MAX_STRING_BYTES {
                    return Err(self.limit_error(position, "string is too long".into()));
                }
                Ok(JsVal::String(text))
            }
            "string.slice" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "slice needs a string"));
                };
                let chars: Vec<char> = text.chars().collect();
                let len = chars.len() as i64;
                let start = normalize_index(
                    values.first().map(|v| as_number(v)).transpose()?.unwrap_or(0.0),
                    len,
                );
                let end = normalize_index(
                    values.get(1).map(|v| as_number(v)).transpose()?.unwrap_or(len as f64),
                    len,
                );
                let text: String = if start >= end {
                    String::new()
                } else {
                    chars[start as usize..end as usize].iter().collect()
                };
                Ok(JsVal::String(text))
            }
            "string.toUpperCase" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "toUpperCase needs a string"));
                };
                Ok(JsVal::String(text.to_uppercase()))
            }
            "string.toLowerCase" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "toLowerCase needs a string"));
                };
                Ok(JsVal::String(text.to_lowercase()))
            }
            "string.charAt" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "charAt needs a string"));
                };
                let chars: Vec<char> = text.chars().collect();
                let index = match values.first() {
                    Some(value) => {
                        let value = as_number(value)?;
                        if value.is_finite() { value.trunc() as i64 } else { 0 }
                    }
                    None => 0,
                };
                return Ok(JsVal::String(if index < 0 || index >= chars.len() as i64 {
                    String::new()
                } else {
                    chars[index as usize].to_string()
                }));
            }
            "string.startsWith" | "string.endsWith" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "string method needs a string"));
                };
                let search = match values.first() {
                    Some(JsVal::String(text)) => text.chars().collect::<Vec<_>>(),
                    _ => {
                        return Err(invalid(
                            "GENERATOR_ERROR",
                            format!("{bound} expects a string argument"),
                        ));
                    }
                };
                let chars: Vec<char> = text.chars().collect();
                let len = chars.len() as i64;
                let position = match values.get(1) {
                    Some(value) => {
                        let value = as_number(value)?;
                        if value.is_finite() {
                            value.trunc() as i64
                        } else if value.is_sign_negative() {
                            0
                        } else {
                            len
                        }
                    }
                    None => {
                        if bound == "string.startsWith" {
                            0
                        } else {
                            len
                        }
                    }
                };
                let position = position.clamp(0, len) as usize;
                let matched = if bound == "string.startsWith" {
                    chars[position..].starts_with(&search)
                } else {
                    chars[..position].ends_with(&search)
                };
                return Ok(JsVal::Bool(matched));
            }
            "string.substring" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "substring needs a string"));
                };
                let chars: Vec<char> = text.chars().collect();
                let len = chars.len() as i64;
                let clamp_index = |value: f64| -> i64 {
                    if value.is_finite() {
                        value.trunc() as i64
                    } else if value.is_sign_negative() {
                        0
                    } else {
                        len
                    }
                };
                let mut start = match values.first() {
                    Some(value) => clamp_index(as_number(value)?).clamp(0, len),
                    None => 0,
                };
                let mut end = match values.get(1) {
                    Some(value) => clamp_index(as_number(value)?).clamp(0, len),
                    None => len,
                };
                if start > end {
                    std::mem::swap(&mut start, &mut end);
                }
                let text: String = chars[start as usize..end as usize].iter().collect();
                return Ok(JsVal::String(text));
            }
            "string.split" => {
                let JsVal::String(text) = receiver else {
                    return Err(invalid("GENERATOR_ERROR", "split needs a string"));
                };
                let separator = match values.first() {
                    Some(JsVal::String(text)) => text.clone(),
                    None => return Err(invalid("GENERATOR_ERROR", "split expects a separator")),
                    _ => return Err(invalid("GENERATOR_ERROR", "split separator must be a string")),
                };
                let parts: Vec<JsVal> = if separator.is_empty() {
                    text.chars().map(|ch| JsVal::String(ch.to_string())).collect()
                } else {
                    text.split(&separator).map(|part| JsVal::String(part.to_owned())).collect()
                };
                if parts.len() > MAX_ARRAY_LEN {
                    return Err(self.limit_error(position, "array is too large".into()));
                }
                self.array(parts, position)
            }
            other => Err(invalid(
                "GENERATOR_ERROR",
                format!("Unsupported bound method `{other}`"),
            )),
        }
    }
    fn validate_outputs(&self) -> Result<BTreeMap<String, String>> {
        let JsVal::Object(map) = &self.output else {
            return Err(invalid(
                "GENERATOR_OUTPUT",
                "generate(inputs) must return { outputs: { ... } }",
            ));
        };
        let map = map.borrow();
        let Some(JsVal::Object(outputs)) = map.get("outputs") else {
            return Err(invalid(
                "GENERATOR_OUTPUT",
                "generate(inputs) must return an object with `outputs`",
            ));
        };
        let outputs = outputs.borrow();
        let declared: BTreeSet<&String> = self.generator.outputs.iter().collect();
        for name in outputs.keys() {
            if !declared.contains(name) {
                return Err(invalid(
                    "GENERATOR_OUTPUT",
                    format!("Generator returned undeclared output `{name}`"),
                )
                .with_details(json!({"output":name,"declared":self.generator.outputs})));
            }
        }
        let mut result = BTreeMap::new();
        for output in &self.generator.outputs {
            let Some(value) = outputs.get(output) else {
                return Err(invalid(
                    "GENERATOR_OUTPUT",
                    format!("Generator is missing declared output `{output}`"),
                )
                .with_details(json!({"output":output,"declared":self.generator.outputs})));
            };
            let key = match value {
                JsVal::Object(handle) => match handle.borrow().get("__cad_key") {
                    Some(JsVal::String(key)) => key.clone(),
                    _ => None.ok_or_else(|| {
                        invalid(
                            "GENERATOR_OUTPUT",
                            format!("Output `{output}` must be a handle returned by cad.emit"),
                        )
                    })?,
                },
                JsVal::String(key) => key.clone(),
                _ => {
                    return Err(invalid(
                        "GENERATOR_OUTPUT",
                        format!("Output `{output}` must be a handle returned by cad.emit"),
                    ));
                }
            };
            if !self.emitted_keys.contains(&key) {
                return Err(invalid(
                    "GENERATOR_OUTPUT",
                    format!("Output `{output}` names unknown feature key `{key}`"),
                )
                .with_details(json!({"output":output,"feature":key})));
            }
            if result.values().any(|existing| existing == &key) {
                return Err(invalid(
                    "GENERATOR_OUTPUT",
                    format!("Output `{output}` names feature key `{key}` already used by another output"),
                )
                .with_details(json!({"output":output,"feature":key})));
            }
            result.insert(output.clone(), key);
        }
        Ok(result)
    }
}

fn strict_equal(left: &JsVal, right: &JsVal) -> bool {
    match (left, right) {
        (JsVal::Number(a), JsVal::Number(b)) => a == b,
        (JsVal::String(a), JsVal::String(b)) => a == b,
        (JsVal::Bool(a), JsVal::Bool(b)) => a == b,
        (JsVal::Null, JsVal::Null) => true,
        (JsVal::Array(a), JsVal::Array(b)) => Rc::ptr_eq(a, b),
        (JsVal::Object(a), JsVal::Object(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

/// Deterministic total order used by `Array.prototype.sort`. Values of the
/// same primitive type sort naturally; mixed types fall back to a stable type
/// ranking and structural representation so the result never depends on
/// runtime hashing or address layout.
fn compare_values(left: &JsVal, right: &JsVal) -> std::cmp::Ordering {
    fn rank(value: &JsVal) -> u8 {
        match value {
            JsVal::Number(_) => 0,
            JsVal::String(_) => 1,
            JsVal::Bool(_) => 2,
            JsVal::Null => 3,
            JsVal::Array(_) => 4,
            JsVal::Object(_) => 5,
        }
    }
    let order = rank(left).cmp(&rank(right));
    if order != std::cmp::Ordering::Equal {
        return order;
    }
    match (left, right) {
        (JsVal::Number(a), JsVal::Number(b)) => a.total_cmp(b),
        (JsVal::String(a), JsVal::String(b)) => a.cmp(b),
        (JsVal::Bool(a), JsVal::Bool(b)) => a.cmp(b),
        (JsVal::Null, JsVal::Null) => std::cmp::Ordering::Equal,
        _ => format!("{left:?}").cmp(&format!("{right:?}")),
    }
}

fn truthy(value: &JsVal) -> bool {
    match value {
        JsVal::Number(number) => *number != 0.0 && !number.is_nan(),
        JsVal::String(text) => !text.is_empty(),
        JsVal::Bool(value) => *value,
        JsVal::Null => false,
        JsVal::Array(_) | JsVal::Object(_) => true,
    }
}

fn as_number(value: &JsVal) -> Result<f64> {
    match value {
        JsVal::Number(number) => Ok(*number),
        _ => Err(invalid("GENERATOR_ERROR", "Expected a number")),
    }
}

fn number_at(values: &[JsVal], index: usize, label: &str) -> Result<f64> {
    match values.get(index) {
        Some(JsVal::Number(number)) => Ok(*number),
        _ => Err(invalid(
            "GENERATOR_ERROR",
            format!("{label} expects numeric argument {}", index + 1),
        )),
    }
}

fn numbers3(values: &[JsVal], label: &str) -> Result<[f64; 3]> {
    let mut output = [0.0; 3];
    for (index, slot) in output.iter_mut().enumerate() {
        *slot = number_at(values, index, label)?;
    }
    Ok(output)
}

fn two_numbers(value: &JsVal, label: &str) -> Result<[f64; 2]> {
    let JsVal::Array(items) = value else {
        return Err(invalid("GENERATOR_ERROR", format!("{label} must be [x, y]")));
    };
    let items = items.borrow();
    if items.len() != 2 {
        return Err(invalid("GENERATOR_ERROR", format!("{label} must be [x, y]")));
    }
    Ok([as_number(&items[0])?, as_number(&items[1])?])
}

fn normalize_index(value: f64, length: i64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    let mut index = value.trunc() as i64;
    if index < 0 {
        index = (length + index).max(0);
    }
    index.clamp(0, length)
}

fn binary(position: (usize, usize), op: &str, left: JsVal, right: JsVal) -> Result<JsVal> {
    let error = |message: String| {
        invalid("GENERATOR_ERROR", message)
            .with_details(json!({"line":position.0,"column":position.1}))
    };
    if matches!(op, "==" | "!=" | "===" | "!==") {
        let equal = match (&left, &right) {
            (JsVal::Number(a), JsVal::Number(b)) => a == b,
            (JsVal::String(a), JsVal::String(b)) => a == b,
            (JsVal::Bool(a), JsVal::Bool(b)) => a == b,
            (JsVal::Null, JsVal::Null) => true,
            _ => false,
        };
        return Ok(JsVal::Bool(if op.starts_with('!') { !equal } else { equal }));
    }
    if matches!(op, "<" | "<=" | ">" | ">=") {
        let (JsVal::Number(a), JsVal::Number(b)) = (&left, &right) else {
            return Err(error("Comparison needs two numbers".into()));
        };
        let result = match op {
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            _ => a >= b,
        };
        return Ok(JsVal::Bool(result));
    }
    if op == "+" {
        if let JsVal::String(a) = &left {
            let b = match &right {
                JsVal::String(b) => b.clone(),
                JsVal::Number(number) => number.to_string(),
                JsVal::Bool(value) => value.to_string(),
                _ => return Err(error("Unsupported string concatenation".into())),
            };
            if a.len().saturating_add(b.len()) > MAX_STRING_BYTES {
                return Err(invalid("GENERATOR_LIMIT", "Generator limit: string is too long")
                    .with_details(json!({"line":position.0,"column":position.1})));
            }
            return Ok(JsVal::String(format!("{a}{b}")));
        }
    }
    let (JsVal::Number(a), JsVal::Number(b)) = (&left, &right) else {
        return Err(error(format!("Operator `{op}` needs two numbers")));
    };
    let value = match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => {
            if *b == 0.0 {
                return Err(error("Division by zero".into()));
            }
            a / b
        }
        "%" => {
            if *b == 0.0 {
                return Err(error("Division by zero".into()));
            }
            a % b
        }
        "**" => a.powf(*b),
        _ => return Err(error(format!("Unsupported operator `{op}`"))),
    };
    if !value.is_finite() {
        return Err(error("Arithmetic produced a non-finite number".into()));
    }
    Ok(JsVal::Number(value))
}

// ---------------------------------------------------------------------------
// Runtime decision, version pinning and normalized plan comparison (E01/E08)
// ---------------------------------------------------------------------------

/// Recorded runtime decision for generated logic (E01). The workspace has no
/// network access, so a QuickJS prototype could not be vendored or measured.
/// The bounded interpreter was chosen because it needs no new dependency,
/// cannot reach ambient capabilities at all, and interrupts deterministically.
pub fn runtime_decision() -> Value {
    json!({
        "runtime": RUNTIME_ID,
        "api_version": GENERATOR_API_VERSION,
        "chosen": "bounded synchronous Rust subset evaluated in-process",
        "alternatives": [
            {
                "option": "QuickJS behind a disabled capability",
                "outcome": "not chosen",
                "evidence": "the workspace is offline and quickjs-ng is not vendored; adding an engine would add a native dependency without a measured footprint or isolation gain over one contained native worker"
            },
            {
                "option": "reuse the contained native worker for scripting",
                "outcome": "not chosen",
                "evidence": "the kernel worker must stay a typed plan executor; hosting scripts there would give generated code the same process as geometry and break per-evaluation step budgets"
            },
            {
                "option": "bounded synchronous Rust subset",
                "outcome": "chosen",
                "evidence": "no ambient file, network, process, environment, clock, random, module, import or asynchronous capability exists to expose; each evaluation runs with fresh state, bounded steps, wall time, memory, syntax and call depth, arrays, object keys, strings, output bytes and emitted features"
            }
        ],
        "second_engine": "not evaluated: compatibility, footprint and isolation have not failed for the bounded subset",
        "limits": {
            "steps": MAX_STEPS,
            "wall_time_ms": MAX_WALL_TIME_MS,
            "call_depth": MAX_CALL_DEPTH,
            "array_length": MAX_ARRAY_LEN,
            "object_keys": MAX_OBJECT_KEYS,
            "string_bytes": MAX_STRING_BYTES,
            "output_bytes": MAX_OUTPUT_BYTES,
            "generated_features": MAX_GENERATED_FEATURES,
            "source_bytes": MAX_SOURCE_BYTES
        }
    })
}

/// Pinned versions recorded with every generated expansion. Plans
/// are deterministic for one pin; kernel geometry is not promised bitwise
/// identical across machines.
pub fn runtime_pin() -> Value {
    json!({
        "runtime": RUNTIME_ID,
        "generator_api": GENERATOR_API_VERSION,
        "operation": registry::OP_VERSION,
        "document": super::doc::VERSION,
        "plan": super::doc::PLAN_VERSION,
        "kernel": super::doc::KERNEL_ID,
        "worker_protocol": super::PROTOCOL,
        "plan_tolerance_mm": PLAN_TOLERANCE_MM,
    })
}

/// Numeric tolerance used when comparing normalized plans across runs.
pub const PLAN_TOLERANCE_MM: f64 = 1.0e-6;

/// Reject a generator whose API version is outside the pinned runtime.
pub fn check_runtime_pin(generator: &Generator) -> Result<()> {
    if generator.api != GENERATOR_API_VERSION {
        return Err(invalid(
            "UNSUPPORTED_GENERATOR_API",
            format!(
                "Generator API {} is incompatible with {RUNTIME_ID} ({GENERATOR_API_VERSION})",
                generator.api
            ),
        )
        .with_details(json!({
            "found": generator.api,
            "supported": GENERATOR_API_VERSION,
            "runtime": RUNTIME_ID
        })));
    }
    Ok(())
}

/// Normalize a plan for comparison: object keys sorted, numbers rounded to the
/// declared tolerance grid so repeated runs and supported machines compare.
pub fn normalize_plan(plan: &Value, tolerance: f64) -> Value {
    fn walk(value: &Value, tolerance: f64) -> Value {
        match value {
            Value::Number(number) => match number.as_f64() {
                Some(number) if tolerance > 0.0 => {
                    let rounded = (number / tolerance).round() * tolerance;
                    json!(if rounded == 0.0 { 0.0 } else { rounded })
                }
                _ => Value::Number(number.clone()),
            },
            Value::Array(items) => Value::Array(items.iter().map(|item| walk(item, tolerance)).collect()),
            Value::Object(map) => {
                let mut sorted: Vec<(&String, &Value)> = map.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(b.0));
                let mut out = Map::new();
                for (key, item) in sorted {
                    out.insert(key.clone(), walk(item, tolerance));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    walk(plan, tolerance)
}

/// Compare two plans within the declared numeric tolerance. Versions are
/// compared exactly; numbers use `tolerance`.
pub fn plans_agree(left: &Value, right: &Value, tolerance: f64) -> bool {
    fn same(left: &Value, right: &Value, tolerance: f64) -> bool {
        match (left, right) {
            (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() <= tolerance,
                _ => a == b,
            },
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|(a, b)| same(a, b, tolerance))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, value)| b.get(key).is_some_and(|other| same(value, other, tolerance)))
            }
            _ => left == right,
        }
    }
    same(left, right, tolerance)
}

// ---------------------------------------------------------------------------
// Versioned examples and internal source diagnostics (F01/F06/F09)
// ---------------------------------------------------------------------------

/// Twisted blade generator source: two lofted sections with a progressive
/// twist plus a keyed shank child. The blade is patterned natively through a
/// circular occurrence pattern, not by re-running the generator per blade.
pub const TWISTED_BLADE_SOURCE: &str = r#"
function blade_section(root, tip, twist, at) {
    const points = [];
    for (let i = 0; i < 6; i++) {
        const angle = twist + i * 60;
        const radius = i % 2 === 0 ? root : tip;
        const point = cad.polar(radius, angle, [0, 0]);
        points.push([point[0], point[1]]);
    }
    return { profile: { kind: "polygon", points: points }, at: at };
}
function generate(inputs) {
    const blade = cad.loft("blade", {
        sections: [
            blade_section(inputs.root, inputs.tip, 0, [0, 0, 0]),
            blade_section(inputs.root, inputs.tip, inputs.twist, [0, 0, inputs.height])
        ]
    }, "add");
    const shank = cad.cylinder("shank", { diameter: inputs.shank, height: inputs.height * 0.25 }, "add");
    return { outputs: { blade: blade, shank: shank } };
}
"#;

/// The twisted blade generator source text (F06).
pub fn twisted_blade() -> &'static str {
    TWISTED_BLADE_SOURCE
}

/// Authored definition for the twisted blade generator. The managed source
/// digest addresses `TWISTED_BLADE_SOURCE`; the caller publishes those bytes in
/// the managed store before saving a model that references it.
pub fn twisted_blade_generator() -> Generator {
    Generator {
        api: GENERATOR_API_VERSION,
        source: GeneratorSource::managed(sha256_hex(TWISTED_BLADE_SOURCE.as_bytes())),
        inputs: BTreeMap::from([
            (
                "root".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "root".to_owned(),
                },
            ),
            (
                "tip".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "tip".to_owned(),
                },
            ),
            (
                "twist".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "twist".to_owned(),
                },
            ),
            (
                "height".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "height".to_owned(),
                },
            ),
            (
                "shank".to_owned(),
                GeneratorBinding::Parameter {
                    parameter: "shank".to_owned(),
                },
            ),
        ]),
        outputs: vec!["blade".to_owned(), "shank".to_owned()],
        description: Some("Twisted blade lofted from two sections with a patterned shank".into()),
    }
}

/// Versioned API examples. Signatures come from the operation registry; the
/// examples pin the API version they were written against.
pub fn examples() -> Value {
    json!({
        "api_version": GENERATOR_API_VERSION,
        "runtime": RUNTIME_ID,
        "examples": [
            {
                "name": "twisted_blade",
                "description": "Two lofted sections with a twist, plus a keyed shank child.",
                "source_kind": "managed",
                "source_path": managed_path(&sha256_hex(TWISTED_BLADE_SOURCE.as_bytes())),
                "source_digest": sha256_hex(TWISTED_BLADE_SOURCE.as_bytes()),
                "inputs": {
                    "root": {"kind": "parameter", "parameter": "root"},
                    "tip": {"kind": "parameter", "parameter": "tip"},
                    "twist": {"kind": "parameter", "parameter": "twist"},
                    "height": {"kind": "parameter", "parameter": "height"},
                    "shank": {"kind": "parameter", "parameter": "shank"}
                },
                "outputs": ["blade", "shank"],
                "source": TWISTED_BLADE_SOURCE
            }
        ],
        "compatibility": "A generator written for API version 1 keeps working until the API version changes; an unknown future API fails closed and is never upgraded on open."
    })
}

/// Compatibility of one definition with the pinned runtime and API. Returns a
/// structured verdict instead of a boolean so callers can explain it.
pub fn compatibility(generator: &Generator) -> Result<Value> {
    check_runtime_pin(generator)?;
    let GeneratorSource::Managed { digest, path } = &generator.source;
    if !crate::portable::valid_hash(digest) || path != &managed_path(digest) {
        return Err(invalid(
            "INVALID_GENERATOR",
            "Generator source is not a managed digest-addressed entry",
        ));
    }
    Ok(json!({
        "compatible": true,
        "api": generator.api,
        "runtime": RUNTIME_ID,
        "supported_api": GENERATOR_API_VERSION,
        "source_digest": digest,
        "source_path": path
    }))
}

/// Source-level diagnostics restricted to internal repair tools. Never shown
/// in the product: it names the generator, source location and owning feature.
pub fn source_diagnostics(
    error: &Error,
    generator_id: &str,
    owner_feature: &str,
    revision: &str,
) -> Value {
    let details = match error {
        Error::Domain { details, .. } => details.clone(),
        _ => Value::Null,
    };
    json!({
        "internal_only": true,
        "generator": generator_id,
        "owner_feature": owner_feature,
        "document_revision": revision,
        "code": error.code(),
        "message": error.to_string(),
        "line": details.get("line").cloned().unwrap_or(Value::Null),
        "column": details.get("column").cloned().unwrap_or(Value::Null),
        "details": details,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::doc::{Document, SCHEMA};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::Mutex;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Managed store sources for one snippet, keyed by its canonical path.
    fn sources(code: &str) -> BTreeMap<String, String> {
        let digest = sha256_hex(code.as_bytes());
        BTreeMap::from([(managed_path(&digest), code.to_owned())])
    }

    fn generator(code: &str, inputs: Value, outputs: &[&str]) -> Generator {
        Generator {
            api: GENERATOR_API_VERSION,
            source: GeneratorSource::managed(sha256_hex(code.as_bytes())),
            inputs: serde_json::from_value(inputs).unwrap(),
            outputs: outputs.iter().map(|name| (*name).to_owned()).collect(),
            description: None,
        }
    }

    fn expand_snippet(
        id: &str,
        code: &str,
        inputs: &BTreeMap<String, Value>,
        outputs: &[&str],
    ) -> Result<Expansion> {
        let definition = generator(code, json!({}), outputs);
        expand(id, &definition, inputs, &sources(code), "upstream")
    }

    const BOX_SOURCE: &str =
        "function generate(inputs) { const b = cad.box(\"base\", { size: [4,2,3] }); return { outputs: { base: b } }; }";

    #[test]
    fn evaluates_managed_generator_with_math_and_helpers() {
        let _serial = serial();
        let source = r#"
            function generate(inputs) {
                const points = [];
                for (let i = 0; i < 4; i++) {
                    const point = cad.polar(inputs.radius, 90 * i, [0, 0]);
                    points.push([point[0], point[1]]);
                }
                const profile = { kind: "polygon", points: [[-5, -5], [5, -5], [5, 5], [-5, 5]] };
                const loft = cad.loft("blade", {
                    sections: [
                        { profile: profile, at: [0, 0, 0] },
                        { profile: profile, at: [0, 0, 10] }
                    ]
                });
                const hole = cad.cylinder("hole", { diameter: 2, height: 20 }, "cut");
                return { outputs: { blade: loft, bore: hole } };
            }
        "#;
        let g = generator(
            source,
            json!({"radius": {"kind":"value","value":8}}),
            &["blade", "bore"],
        );
        let expansion = expand(
            "gen:test",
            &g,
            &BTreeMap::from([("radius".into(), json!(8.0))]),
            &sources(source),
            "upstream",
        )
        .unwrap();
        assert_eq!(expansion.features.len(), 2);
        assert_eq!(expansion.features[0].key, "blade");
        assert_eq!(expansion.features[1].operation, "cut");
        assert_eq!(expansion.outputs.get("blade").unwrap(), "blade");
        assert_eq!(expansion.source_kind, "managed");
        assert_eq!(expansion.source_path.as_deref(), Some(g.source.path()));
        assert!(expansion.features[0].line >= 1);
    }

    #[test]
    fn rejects_missing_outputs_undeclared_outputs_duplicate_keys_and_invalid_params() {
        let _serial = serial();
        let cases = [
            ("function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: {} }; }", "missing"),
            ("function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { extra: b } }; }", "undeclared"),
            ("function generate(inputs) { const a = cad.box(\"a\", { size: [1,1,1] }); const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { main: a } }; }", "collision"),
            ("function generate(inputs) { const b = cad.box(\"a\", { size: [0,1,1], nope: 1 }); return { outputs: { main: b } }; }", "unknown"),
        ];
        for (code, expected) in cases {
            let error = expand_snippet("gen:bad", code, &BTreeMap::new(), &["main"]).unwrap_err();
            assert!(
                error.code().contains("GENERATOR"),
                "{expected}: {error:?}"
            );
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn rejects_malformed_returns() {
        let _serial = serial();
        for code in [
            "function generate(inputs) { return 5; }",
            "function generate(inputs) { return { outputs: [] }; }",
            "function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { main: 5 } }; }",
            "function generate(inputs) { }",
        ] {
            let error = expand_snippet("gen:bad", code, &BTreeMap::new(), &["main"]).unwrap_err();
            assert!(
                matches!(error.code(), "GENERATOR_OUTPUT" | "GENERATOR_ERROR" | "GENERATOR_SYNTAX"),
                "{code}: {error:?}"
            );
        }
    }

    #[test]
    fn custom_twisted_parametric_generator_uses_math_constants_loops_arrays_and_helpers() {
        let _serial = serial();
        let source = r#"
            function generate(inputs) {
                const labels = ["z", "a", "z", "b"];
                const sorted = labels.slice();
                sorted.sort();
                const unique = [];
                for (let i = 0; i < sorted.length; i++) {
                    const label = sorted.at(i);
                    if (!unique.includes(label)) {
                        unique.push(label);
                    }
                }
                const order = unique.join("-");
                const first = sorted.indexOf("a");
                const hasZ = sorted.includes("z");
                const letter = order.charAt(0);
                const starts = order.startsWith("a");
                const ends = order.endsWith("z");
                const prefix = order.substring(0, 3);
                const turns = (first + 1) + (hasZ ? 1 : 0) + (letter === "a" ? 1 : 0) + (starts ? 1 : 0) + (ends ? 1 : 0) + prefix.length;
                const sections = [];
                for (let i = 0; i < 2; i++) {
                    const t = i;
                    const scale = 1 + Math.sqrt(Math.pow(inputs.tip, 2)) / Math.PI;
                    const angle = Math.PI / 6 * turns
                        + Math.E * 0 + Math.LN2 * 0 + Math.SQRT2 * 0
                        + Math.LN10 * 0 + Math.LOG2E * 0 + Math.LOG10E * 0;
                    const radius = inputs.root + (inputs.tip - inputs.root) * t * scale
                        + Math.sin(angle) * 0 + Math.cos(0) * 0 + Math.atan2(0, 1) * 0;
                    const points = [];
                    for (let j = 0; j < 6; j++) {
                        const p = cad.polar(radius, angle / Math.PI * 180 + j * 60, [0, 0]);
                        points.push([p[0], p[1]]);
                    }
                    sections.push({
                        profile: { kind: "polygon", points: points },
                        at: [0, 0, inputs.height * t]
                    });
                }
                const blade = cad.loft("blade", { sections: sections }, "add");
                return { outputs: { blade: blade } };
            }
        "#;
        let definition = generator(
            source,
            json!({
                "root": {"kind":"parameter","parameter":"root"},
                "tip": {"kind":"parameter","parameter":"tip"},
                "height": {"kind":"parameter","parameter":"height"}
            }),
            &["blade"],
        );
        let store = sources(source);
        let inputs = BTreeMap::from([
            ("root".to_owned(), json!(8.0)),
            ("tip".to_owned(), json!(4.0)),
            ("height".to_owned(), json!(20.0)),
        ]);
        let expansion = expand("gen:twisted", &definition, &inputs, &store, "u").unwrap();
        assert_eq!(expansion.features.len(), 1);
        let feature = &expansion.features[0];
        assert_eq!(feature.key, "blade");
        assert_eq!(feature.kind, "loft");
        assert_eq!(feature.operation, "add");
        let sections = feature.params["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 2);
        let points = sections[0]["profile"]["points"].as_array().unwrap();
        assert_eq!(points.len(), 6);
        assert_eq!(sections[1]["at"], json!([0.0, 0.0, 20.0]));
        // turns = (0+1) + 1 + 1 + 1 + 1 + 3 = 8, angle = 8*PI/6.
        let angle = 8.0 * std::f64::consts::PI / 6.0;
        let expected_x = 8.0 * angle.cos();
        let expected_y = 8.0 * angle.sin();
        assert!((points[0][0].as_f64().unwrap() - expected_x).abs() < 1e-9);
        assert!((points[0][1].as_f64().unwrap() - expected_y).abs() < 1e-9);
        // The section radius depends on the parametric tip input through Math.sqrt/Math.pow.
        let changed = expand(
            "gen:twisted",
            &definition,
            &BTreeMap::from([
                ("root".to_owned(), json!(8.0)),
                ("tip".to_owned(), json!(2.0)),
                ("height".to_owned(), json!(20.0)),
            ]),
            &store,
            "u",
        )
        .unwrap();
        let changed_sections = changed.features[0].params["sections"].as_array().unwrap();
        let changed_points = changed_sections[1]["profile"]["points"].as_array().unwrap();
        let radius = 8.0 + (2.0 - 8.0) * (1.0 + 2.0 / std::f64::consts::PI);
        let changed_angle = angle;
        assert!(
            (changed_points[0][0].as_f64().unwrap()
                - radius * changed_angle.cos())
                .abs()
                < 1e-9
        );
        assert_ne!(
            sections[1]["profile"]["points"][0],
            changed_sections[1]["profile"]["points"][0]
        );
    }

    #[test]
    fn capabilities_list_constants_and_methods_and_ambient_capabilities_stay_absent() {
        let _serial = serial();
        let capabilities = capabilities();
        let syntax = capabilities["supported_syntax"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Math constants PI/E/SQRT2/LN2/LN10/LOG2E/LOG10E",
            "indexOf/includes/at/sort",
            "charAt/startsWith/endsWith/substring",
            "log/exp",
        ] {
            assert!(
                syntax.contains(expected),
                "capabilities must list `{expected}`: {syntax}"
            );
        }
        let omitted = capabilities["omitted_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in ["filesystem", "network", "clock", "random", "eval"] {
            assert!(omitted.contains(expected), "omitted capabilities must list `{expected}`");
        }
        for code in [
            "function generate(inputs) { const x = Math.random(); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = Date.now(); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = JSON.stringify({ a: 1 }); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = globalThis; return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = performance.now(); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = setTimeout(function () {}, 0); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = fetch(\"https://x\"); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = process.env; return { outputs: { main: x } }; }",
        ] {
            let error = expand_snippet("gen:absent", code, &BTreeMap::new(), &["main"]).unwrap_err();
            assert!(
                matches!(error.code(), "GENERATOR_ERROR" | "GENERATOR_LIMIT" | "GENERATOR_SYNTAX"),
                "{code}: {error:?}"
            );
        }
    }

    #[test]
    fn math_constants_and_bound_methods_have_bounded_deterministic_semantics() {
        let _serial = serial();
        let source = r#"
            function generate(inputs) {
                const constants = [
                    Math.PI, Math.E, Math.SQRT2, Math.LN2,
                    Math.LN10, Math.LOG2E, Math.LOG10E
                ];
                const numbers = [3, 1, 2, 1];
                const sorted = numbers.slice();
                sorted.sort();
                const stringSorted = ["b", "a", "c"];
                stringSorted.sort();
                const mixed = [1, "b", null, true, "a", 2];
                mixed.sort();
                const values = [
                    constants[0],
                    sorted[0], sorted[3],
                    numbers.indexOf(2),
                    numbers.indexOf(9),
                    numbers.indexOf(1, 2),
                    numbers.includes(1),
                    numbers.includes(4),
                    sorted.at(-1),
                    sorted.at(9),
                    "abc".charAt(1),
                    "abc".charAt(5),
                    "abc".startsWith("ab") ? 1 : 0,
                    "abc".startsWith("bc", 1) ? 1 : 0,
                    "abc".endsWith("bc") ? 1 : 0,
                    "abc".endsWith("ab", 2) ? 1 : 0,
                    "abcdef".substring(1, 3),
                    "abcdef".substring(4, 1),
                    "abcdef".substring(-2, 2),
                    stringSorted.join(""),
                    mixed.length
                ];
                const b = cad.box("box", { size: [values.length, values[0], values[1]] });
                return { outputs: { main: b } };
            }
        "#;
        let expansion = expand_snippet("gen:methods", source, &BTreeMap::new(), &["main"]).unwrap();
        let size = &expansion.features[0].params["size"];
        assert_eq!(size[0], json!(21.0));
        assert_eq!(size[1], json!(std::f64::consts::PI));
        assert_eq!(size[2], json!(1.0));
    }

    #[test]
    fn blocks_ambient_capabilities() {
        let _serial = serial();
        for code in [
            "function generate(inputs) { const x = fetch(\"http://x\"); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = process.env; return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = Math.random(); return { outputs: { main: x } }; }",
            "function generate(inputs) { const x = Date.now(); return { outputs: { main: x } }; }",
            "function generate(inputs) { import(\"x\"); }",
            "function generate(inputs) { const x = require(\"fs\"); return { outputs: { main: x } }; }",
        ] {
            let error = expand_snippet("gen:bad", code, &BTreeMap::new(), &["main"]).unwrap_err();
            assert!(
                matches!(error.code(), "GENERATOR_ERROR" | "GENERATOR_LIMIT" | "GENERATOR_SYNTAX"),
                "{code}: {error:?}"
            );
        }
    }

    #[test]
    fn bounds_endless_computation_and_runaway_recursion() {
        let _serial = serial();
        let endless = "function generate(inputs) { while (true) {} }";
        assert_eq!(
            expand_snippet("gen:loop", endless, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
        let recursion =
            "function generate(inputs) { function f(n) { return f(n + 1); } return f(0); }";
        assert_eq!(
            expand_snippet("gen:rec", recursion, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
        let nested = "function generate(inputs) { let s = \"x\"; while (true) { s = s + s; } }";
        assert_eq!(
            expand_snippet("gen:str", nested, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
    }

    fn limit_code(id: &str, body: &str) -> String {
        let code = format!("function generate(inputs) {{ {body} }}");
        expand_snippet(id, &code, &BTreeMap::new(), &["main"])
            .unwrap_err()
            .code()
            .to_owned()
    }

    #[test]
    fn hostile_nesting_fails_to_parse_instead_of_overflowing_the_stack() {
        let _serial = serial();
        let n = 9_000;
        for (name, body) in [
            ("parens", format!("return {}1{};", "(".repeat(n), ")".repeat(n))),
            ("arrays", format!("return {}{};", "[".repeat(n), "]".repeat(n))),
            ("objects", format!("return {}1{};", "{a:".repeat(n), "}".repeat(n))),
            ("unary", format!("return {}1;", "!".repeat(n))),
            ("power", format!("return 1{};", "**1".repeat(n))),
            ("sum", format!("return 1{};", "+1".repeat(n))),
            ("members", format!("return inputs{};", ".a".repeat(n))),
            ("indexes", format!("return inputs{};", "[0]".repeat(n))),
            ("calls", format!("return inputs{};", "()".repeat(n))),
            ("conditional", format!("return {}1;", "1?1:".repeat(n))),
            ("assign", format!("let a; {}1;", "a=".repeat(n))),
            ("blocks", format!("{}{}", "{".repeat(n), "}".repeat(n))),
            ("else", format!("if(0);{}", "else if(0);".repeat(5_000))),
        ] {
            assert_eq!(limit_code(name, &body), "GENERATOR_SYNTAX", "{name}");
        }
        // The deepest allowed code still runs through the deepest allowed calls.
        let sum = "+1".repeat(MAX_SYNTAX_DEPTH - 10);
        let deep = format!(
            "function f(n) {{ return f(n + 1){sum}; }} return f(0);"
        );
        assert_eq!(limit_code("deep", &deep), "GENERATOR_LIMIT");
    }

    #[test]
    fn hostile_values_are_bounded_and_released_without_recursion() {
        let _serial = serial();
        // A long chain and a cycle are freed without recursing.
        for body in [
            "let a = []; for (let i = 0; i < 15000; i++) { a = [a]; } return a;",
            "let o = {}; for (let i = 0; i < 15000; i++) { o = { a: o }; } return o;",
            "const a = []; a.push(a); return a;",
        ] {
            assert_eq!(limit_code("release", body), "GENERATOR_OUTPUT", "{body}");
        }
        assert_eq!(
            limit_code("cycle", "const o = {}; o.a = o; for (const x of o) {}"),
            "GENERATOR_ERROR"
        );
        for body in [
            // Cyclic or exponentially shared values are never written out.
            "const a = [1]; a.push(a); a.sort();",
            "const a = []; const b = [a]; a.push(b); a.push(b); a.sort();",
            "let a = [1]; for (let i = 0; i < 25; i++) { a = [a, a, a, a]; } cad.box(\"k\", { size: a });",
            // Memory held in many large arrays or strings.
            "let a = []; for (let i = 0; i < 4096; i++) { a.push(1); } const all = []; while (true) { all.push(a.slice(0)); }",
            "let s = \"x\"; for (let i = 0; i < 12; i++) { s = s + s; } const all = []; while (true) { const row = []; all.push(row); for (let i = 0; i < 4000; i++) { row.push(s); } }",
        ] {
            assert_eq!(limit_code("bounded", body), "GENERATOR_LIMIT", "{body}");
        }
    }

    #[test]
    fn total_time_is_shared_by_all_generators_in_a_compile() {
        let mut used = Duration::ZERO;
        let slice = Duration::from_millis(MAX_TOTAL_WALL_TIME_MS / 2);
        assert!(charge_total_time(&mut used, slice, "gen:a").is_ok());
        assert!(charge_total_time(&mut used, slice, "gen:b").is_ok());
        let error = charge_total_time(&mut used, slice, "gen:c").unwrap_err();
        assert_eq!(error.code(), "GENERATOR_LIMIT");
    }

    #[test]
    fn bounds_oversized_arrays_object_keys_and_emitted_features() {
        let _serial = serial();
        let arrays = "function generate(inputs) { const a = []; while (true) { a.push(1); } }";
        assert_eq!(
            expand_snippet("gen:arr", arrays, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
        let objects = "function generate(inputs) { const o = {}; let i = 0; while (true) { o[\"k\" + i] = i; i++; } }";
        assert_eq!(
            expand_snippet("gen:obj", objects, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
        let features = "function generate(inputs) { let i = 0; while (true) { cad.box(\"k\" + i, { size: [1,1,1] }); i++; } }";
        assert_eq!(
            expand_snippet("gen:many", features, &BTreeMap::new(), &["main"])
                .unwrap_err()
                .code(),
            "GENERATOR_LIMIT"
        );
    }

    #[test]
    fn each_evaluation_starts_with_fresh_state() {
        let _serial = serial();
        let source = r#"
            function generate(inputs) {
                let calls = 0;
                function bump() { calls = calls + 1; return calls; }
                bump();
                const b = cad.box("base", { size: [bump(), 2, 3] });
                return { outputs: { base: b } };
            }
        "#;
        let definition = generator(source, json!({}), &["base"]);
        let store = sources(source);
        let first = expand("gen:state", &definition, &BTreeMap::new(), &store, "u").unwrap();
        let second = expand("gen:state", &definition, &BTreeMap::new(), &store, "u").unwrap();
        assert_eq!(first.features.len(), 1);
        assert_eq!(first.features[0].params["size"], json!([2.0, 2.0, 3.0]));
        assert_eq!(second.features.len(), 1);
        assert_eq!(second.features[0].params["size"], json!([2.0, 2.0, 3.0]));
        // Top-level state is never executed, so nothing leaks between runs.
        let top_level = "var leaked = 1; function generate(inputs) { const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { main: b } }; }";
        let definition = generator(top_level, json!({}), &["main"]);
        let store = sources(top_level);
        assert!(expand("gen:top", &definition, &BTreeMap::new(), &store, "u").is_ok());
    }

    #[test]
    fn caches_validated_expansions_and_never_caches_failures() {
        let _serial = serial();
        clear_cache();
        reset_evaluation_count();
        let source = "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 2, 3] }); return { outputs: { base: b } }; }";
        let g = generator(
            source,
            json!({"w": {"kind":"parameter","parameter":"w"}}),
            &["base"],
        );
        let store = sources(source);
        let inputs = BTreeMap::from([("w".to_owned(), json!(4.0))]);
        let first = expand("gen:cache", &g, &inputs, &store, "u1").unwrap();
        let count = evaluation_count();
        let second = expand("gen:cache", &g, &inputs, &store, "u1").unwrap();
        assert_eq!(first, second);
        assert_eq!(evaluation_count(), count, "validated expansion must be reused");
        let changed = expand(
            "gen:cache",
            &g,
            &BTreeMap::from([("w".to_owned(), json!(5.0))]),
            &store,
            "u1",
        )
        .unwrap();
        assert_ne!(changed.cache_key, first.cache_key);
        assert_eq!(evaluation_count(), count + 1);
        let failed_source = "function generate(inputs) { return { outputs: { main: cad.box(\"a\", { size: [0,1,1] }) } }; }";
        let failed = generator(failed_source, json!({}), &["main"]);
        let failed_store = sources(failed_source);
        let before = evaluation_count();
        assert!(expand("gen:fail", &failed, &BTreeMap::new(), &failed_store, "u").is_err());
        let after = evaluation_count();
        assert!(expand("gen:fail", &failed, &BTreeMap::new(), &failed_store, "u").is_err());
        assert_eq!(
            evaluation_count(),
            after + 1,
            "failed source is evaluated again, not cached"
        );
        assert_eq!(after, before + 1);
    }

    #[test]
    fn cancellation_interrupts_evaluation_and_discards_the_result() {
        let _serial = serial();
        clear_cache();
        let source = "function generate(inputs) { let i = 0; while (i < 10000) { i++; } const b = cad.box(\"a\", { size: [1,1,1] }); return { outputs: { main: b } }; }";
        let g = generator(source, json!({}), &["main"]);
        let store = sources(source);
        let cancelled = Arc::new(AtomicBool::new(true));
        let check: CancelCheck = {
            let flag = Arc::clone(&cancelled);
            Arc::new(move || flag.load(AtomicOrdering::SeqCst))
        };
        let error = expand_cancellable("gen:cancel", &g, &BTreeMap::new(), &store, "u", Some(&check))
            .unwrap_err();
        assert_eq!(error.code(), "GENERATOR_CANCELLED");
        // A cancelled evaluation is not cached; a fresh run without cancellation succeeds.
        cancelled.store(false, AtomicOrdering::SeqCst);
        let expansion =
            expand_cancellable("gen:cancel", &g, &BTreeMap::new(), &store, "u", Some(&check)).unwrap();
        assert_eq!(expansion.features.len(), 1);
    }

    #[test]
    fn managed_source_rejects_inline_code_arbitrary_paths_urls_and_unknown_fields() {
        let _serial = serial();
        let digest = sha256_hex(BOX_SOURCE.as_bytes());
        let cases = [
            (json!({"kind":"inline","code":BOX_SOURCE}), "inline_code"),
            (json!({"kind":"project","path":"generators/box.js","digest":digest}), "arbitrary_path"),
            (json!({"kind":"project","path":"https://example.test/box.js","digest":digest}), "remote_source"),
            (json!({"kind":"url","path":"https://example.test/box.js","digest":digest}), "remote_source"),
            (json!({"kind":"project","path":managed_path(&digest),"digest":digest,"code":BOX_SOURCE}), "unknown_field"),
            (json!({"kind":"project","path":managed_path(&digest)}), "missing_digest"),
            (json!({"kind":"project","path":".cadpad/generators/not-a-digest.js","digest":"x"}), "invalid_digest"),
        ];
        for (source, reason) in cases {
            let error = validate_source_object("gen:bad", &source).unwrap_err();
            assert_eq!(error.code(), "INVALID_GENERATOR");
            let details = match &error {
                Error::Domain { details, .. } => details.clone(),
                _ => Value::Null,
            };
            assert_eq!(details["reason"], json!(reason), "{source}");
        }
        // The same rejection applies while opening a document with inline code.
        let document = json!({
            "schema": SCHEMA, "version": 1, "name": "Inline", "units": "mm",
            "generators": {"gen:bad": {
                "api": GENERATOR_API_VERSION,
                "source": {"kind": "inline", "code": BOX_SOURCE},
                "outputs": ["base"]
            }},
            "parts": [], "occurrences": [], "outputs": []
        });
        let error = Document::from_value(document).unwrap_err();
        assert_eq!(error.code(), "INVALID_GENERATOR");
    }

    #[test]
    fn managed_source_digest_is_verified_before_use() {
        let _serial = serial();
        let g = generator(BOX_SOURCE, json!({}), &["base"]);
        let mut store = sources(BOX_SOURCE);
        let expansion = expand("gen:managed", &g, &BTreeMap::new(), &store, "u").unwrap();
        assert_eq!(expansion.source_digest, g.source.digest());
        // Changed bytes at the managed path fail closed.
        let path = g.source.path().to_owned();
        store.insert(path.clone(), format!("{BOX_SOURCE}\n// changed"));
        let error = expand("gen:managed", &g, &BTreeMap::new(), &store, "u").unwrap_err();
        assert_eq!(error.code(), "SOURCE_DIGEST_MISMATCH");
        // Missing bytes fail closed with a safe action.
        store.remove(&path);
        let error = expand("gen:managed", &g, &BTreeMap::new(), &store, "u").unwrap_err();
        assert_eq!(error.code(), "GENERATOR_SOURCE_MISSING");
        // A file at an arbitrary path is never resolved.
        let mut foreign = sources(BOX_SOURCE);
        let code = foreign.remove(&path).unwrap();
        foreign.insert("generators/box.js".into(), code);
        let error = expand("gen:managed", &g, &BTreeMap::new(), &foreign, "u").unwrap_err();
        assert_eq!(error.code(), "GENERATOR_SOURCE_MISSING");
    }

    #[test]
    fn document_validation_rejects_unknown_future_generator_api_and_undeclared_measurements() {
        let _serial = serial();
        let g = generator(BOX_SOURCE, json!({}), &["base"]);
        let mut document = Document::blank("bad");
        let mut future = g.clone();
        future.api = 2;
        document.generators.insert("gen:bad".into(), future);
        let error = document.validate().unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_GENERATOR_API");
        let mut future = g.clone();
        future.api = 2;
        assert_eq!(
            check_runtime_pin(&future).unwrap_err().code(),
            "UNSUPPORTED_GENERATOR_API"
        );
        // Without any generator, a declared measurement binding is validated too.
        let mut document = Document::blank("measure");
        let mut measured = g;
        measured.inputs.insert(
            "width".into(),
            GeneratorBinding::Measurement {
                measurement: "plate.width".into(),
            },
        );
        document.generators.insert("gen:measure".into(), measured);
        let error = document.validate().unwrap_err();
        assert_eq!(error.code(), "UNDECLARED_MEASUREMENT");
    }

    fn rotor_document(generator_value: Value) -> Value {
        json!({
            "schema": SCHEMA, "version": 1, "name": "Rotor", "units": "mm",
            "parameters": {
                "root": {"value": 6.0, "unit": "mm"},
                "tip": {"value": 2.0, "unit": "mm"},
                "twist": {"value": 30.0, "unit": "deg"},
                "height": {"value": 40.0, "unit": "mm"},
                "shank": {"value": 8.0, "unit": "mm"}
            },
            "generators": {"gen:blade": generator_value},
            "parts": [{
                "id": "part:rotor", "name": "rotor",
                "features": [{"id": "feat:blade", "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:blade", "feature": "feat:blade", "role": "blade", "expected": "one"}]
            }],
            "occurrences": [{"id": "occ:rotor", "name": "rotor", "part": "part:rotor"}],
            "outputs": [{"id": "out:main", "occurrences": ["occ:rotor"], "formats": ["step"]}]
        })
    }

    fn rotor_generator_value(definition: &Generator) -> Value {
        serde_json::to_value(definition).unwrap()
    }

    #[test]
    fn twisted_blade_builds_lofted_sections_and_removed_keyed_child_fails_visibly() {
        let _serial = serial();
        let definition = twisted_blade_generator();
        let document = Document::from_value(rotor_document(rotor_generator_value(&definition))).unwrap();
        let compiled = document
            .compile_with_sources(&sources(twisted_blade()))
            .unwrap();
        let part = &compiled.plan.parts[0];
        assert_eq!(part.features.len(), 2);
        assert_eq!(part.features[0].id, "feat:blade:blade");
        assert_eq!(part.features[0].kind, "loft");
        assert_eq!(part.features[1].id, "feat:blade:shank");
        assert_eq!(part.references[0].feature, "feat:blade:blade");
        let info = part.features[0].generated.as_ref().unwrap();
        assert_eq!(info.owner_feature, "feat:blade");
        assert_eq!(info.source_kind, "managed");
        assert_eq!(info.source_digest, definition.source.digest());
        // Removing the keyed `blade` child while the reference still names it
        // fails visibly instead of rebinding a neighbour.
        let shank_only = "function generate(inputs) { const s = cad.cylinder(\"shank\", { diameter: inputs.shank, height: 8 }, \"add\"); return { outputs: { shank: s } }; }";
        let mut changed = definition.clone();
        changed.source = GeneratorSource::managed(sha256_hex(shank_only.as_bytes()));
        let document =
            Document::from_value(rotor_document(rotor_generator_value(&changed))).unwrap();
        let error = document
            .compile_with_sources(&sources(shank_only))
            .unwrap_err();
        assert!(
            matches!(error.code(), "GENERATOR_OUTPUT" | "UNKNOWN_REFERENCE"),
            "{error:?}"
        );
        assert!(
            error.to_string().contains("blade"),
            "the missing keyed child must be named: {error}"
        );
        assert!(
            error.to_string().contains("gen:blade") || error.to_string().contains("feat:blade"),
            "the owning generator or feature must be named: {error}"
        );
    }

    #[test]
    fn normalizes_plans_for_comparison_across_runs() {
        let left = json!({"b":[1.0000000001, 2.0], "a": {"z": 3.0, "y": 4.0}});
        let right = json!({"a": {"y": 4.0, "z": 3.0}, "b": [1.0, 2.0]});
        assert_eq!(normalize_plan(&left, PLAN_TOLERANCE_MM), normalize_plan(&right, PLAN_TOLERANCE_MM));
        assert!(plans_agree(&left, &right, PLAN_TOLERANCE_MM));
        assert!(!plans_agree(&json!({"a": 1.0}), &json!({"a": 1.01}), PLAN_TOLERANCE_MM));
        let pin = runtime_pin();
        assert_eq!(pin["runtime"], json!(RUNTIME_ID));
        assert_eq!(pin["generator_api"], json!(GENERATOR_API_VERSION));
        let decision = runtime_decision();
        assert_eq!(decision["runtime"], json!(RUNTIME_ID));
        assert!(decision["alternatives"].as_array().is_some_and(|items| items.len() >= 3));
        assert_eq!(examples()["api_version"], json!(GENERATOR_API_VERSION));
        let compatibility = compatibility(&twisted_blade_generator()).unwrap();
        assert_eq!(compatibility["compatible"], json!(true));
    }

    #[test]
    fn source_diagnostics_stay_internal_and_name_the_feature() {
        let _serial = serial();
        let source = "function generate(inputs) { const b = cad.box(\"a\", { size: [0,1,1] }); return { outputs: { main: b } }; }";
        let error = expand_snippet("gen:diag", source, &BTreeMap::new(), &["main"]).unwrap_err();
        let diagnostics = source_diagnostics(&error, "gen:diag", "feat:gen", "rev-1");
        assert_eq!(diagnostics["internal_only"], json!(true));
        assert_eq!(diagnostics["generator"], json!("gen:diag"));
        assert_eq!(diagnostics["owner_feature"], json!("feat:gen"));
        assert_eq!(diagnostics["document_revision"], json!("rev-1"));
    }
}
