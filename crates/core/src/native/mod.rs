//! Native parametric modeling. Rust owns documents, expressions, the evaluation
//! graph and edit transactions; the native worker only executes a typed plan.
pub mod assembly;
pub mod compat;
pub mod component;
pub mod doc;
pub mod expr;
pub mod generator;
pub mod project;
pub mod publication;
pub mod registry;
pub mod session;
pub mod step;
pub mod step_assembly;
pub mod step_geometry;
pub mod step_heal;
pub mod step_roundtrip;
pub mod step_topology;
pub mod step_units;
pub mod step_writer;
pub mod store;

pub use doc::{Compiled, Document, Plan};
pub use expr::{Dim, ExprValue, Parameter, Typed};
pub use session::{Edit, Preview, Session};

use crate::{Result, WorkerConfig};

pub const PROTOCOL: &str = "cadpad-native-1";

/// The pure-Rust native worker available for this target or bundle.
pub fn worker_executable() -> Option<std::path::PathBuf> {
    if !crate::native::compat::candidate_forced()
        && let Some(path) = std::env::var_os("CADPAD_NATIVE_WORKER")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let base = WorkerConfig::bundled(std::path::PathBuf::from("cadpad-native-worker"));
    crate::native::compat::candidate_worker_executable(&base)
}

/// Select the native worker, keeping the base config's lifecycle, admission,
/// sandbox and guardian settings.
fn locate_worker(base: &WorkerConfig) -> Option<std::path::PathBuf> {
    if crate::native::compat::candidate_forced() {
        // Forced candidate mode never falls back to another worker.
        if base.is_native_worker() && base.executable.is_file() {
            return Some(base.executable.clone());
        }
        return crate::native::compat::candidate_worker_executable(base);
    }
    if base.is_native_worker() && base.executable.is_file() {
        return Some(base.executable.clone());
    }
    if let Some(path) = std::env::var_os("CADPAD_NATIVE_WORKER").map(std::path::PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    // A packaged app keeps the native worker next to the configured executable
    // or in a sibling `native` directory.
    if let Some(directory) = base.executable.parent() {
        let name = crate::platform::executable_name("cadpad-native-worker");
        for candidate in [
            directory.join(&name),
            directory.join("native").join(&name),
            directory.join("../native").join(&name),
            directory.join("worker/native").join(&name),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    worker_executable().filter(|path| path.is_file())
}

pub fn worker_config(base: &WorkerConfig) -> Option<WorkerConfig> {
    let executable = locate_worker(base)?;
    Some(WorkerConfig {
        executable,
        args: vec![],
        containment: base.containment,
        guardian_executable: base.guardian_executable.clone(),
        limits: base.limits,
    })
}

pub fn build_params(inputs: &crate::Inputs) -> Result<Option<serde_json::Value>> {
    project::build_params(inputs)
}

/// Add the compiled plan to a worker request.
pub fn augment_build_params(params: &mut serde_json::Value, inputs: &crate::Inputs) -> Result<()> {
    if let Some(native) = build_params(inputs)? {
        let object = params.as_object_mut().ok_or_else(|| {
            crate::Error::domain("INVALID_REQUEST", "Build parameters must be an object")
        })?;
        for (key, value) in native.as_object().into_iter().flatten() {
            object.insert(key.clone(), value.clone());
        }
    }
    Ok(())
}

pub fn is_native(inputs: &crate::Inputs) -> bool {
    project::is_native_inputs(inputs)
}

pub fn schema() -> serde_json::Value {
    let mut schema = registry::document_schema();
    generator::extend_schema(&mut schema);
    schema
}

/// Structured user-facing failure explanation (S06). It names the affected
/// feature, the confirmed cause and a safe next action, and never exposes
/// source, managed paths, stack traces or raw tool payloads.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FailureExplanation {
    pub code: String,
    pub feature: Option<String>,
    pub cause: String,
    pub safe_action: String,
    pub offer_retry: bool,
    pub offer_undo: bool,
}

/// Map one internal failure to a feature name, confirmed cause and safe next
/// action. Unknown causes offer Retry or Undo without guessing a dimension.
pub fn explain(error: &crate::Error, feature: Option<&str>) -> FailureExplanation {
    let code = error.code().to_owned();
    let (cause, safe_action, offer_retry, offer_undo) = match code.as_str() {
        "GENERATOR_APPROVAL_REQUIRED" => (
            "Running this feature's logic is not allowed for this project yet.",
            "Allow regeneration, or keep inspecting the last valid geometry.",
            false,
            false,
        ),
        "GENERATOR_SOURCE_MISSING" => (
            "The logic behind this feature is missing from this project.",
            "Restore the project's feature logic, or undo the change that removed it.",
            true,
            true,
        ),
        "SOURCE_DIGEST_MISMATCH" | "GENERATOR_STORE_CONFLICT" => (
            "The logic behind this feature changed after it was approved.",
            "Review the change and allow regeneration, or restore the approved version.",
            true,
            true,
        ),
        "GENERATOR_LIMIT" | "GENERATOR_CANCELLED" => (
            "This feature's logic took too long or exceeded its limits.",
            "Undo or retry with a simpler change.",
            true,
            true,
        ),
        "GENERATOR_OUTPUT"
        | "GENERATOR_KEY_COLLISION"
        | "GENERATOR_ERROR"
        | "GENERATOR_SYNTAX"
        | "GENERATOR_INVALID_PARAMETER" => (
            "This feature's logic cannot produce a valid model.",
            "Undo the change, or describe a simpler version of this feature.",
            true,
            true,
        ),
        "UNSUPPORTED_GENERATOR_API" | "UNSUPPORTED_DOCUMENT_VERSION" => (
            "This model was saved by a newer Cadpad and opens read-only.",
            "Update Cadpad to edit it; nothing was changed.",
            false,
            false,
        ),
        "ROLLBACK_DESCENDANTS_INVALID" => (
            "Later steps no longer build after this change.",
            "Undo the change, or edit the affected later steps first.",
            false,
            true,
        ),
        "DETACH_UNSUPPORTED" => (
            "This feature cannot be converted to editable steps without losing a reference.",
            "Keep the feature as it is, or change the affected outputs first.",
            false,
            true,
        ),
        "REVISION_CONFLICT" => (
            "The model changed since this change was prepared.",
            "Refresh the model and retry.",
            true,
            false,
        ),
        "PARAMETER_OUT_OF_RANGE" | "INVALID_PARAMETER" | "INVALID_EXPRESSION" => (
            "This value is not valid for the affected feature.",
            "Undo or retry with a different value.",
            true,
            true,
        ),
        "DEPENDENCY_CYCLE" | "MISSING_DEPENDENCY" | "UNDECLARED_MEASUREMENT" => (
            "This change creates a dependency the model cannot satisfy.",
            "Undo the change, or declare the missing input first.",
            false,
            true,
        ),
        _ => (
            "The cause could not be confirmed.",
            "Retry or undo.",
            true,
            true,
        ),
    };
    FailureExplanation {
        code,
        feature: feature.map(str::to_owned),
        cause: cause.to_owned(),
        safe_action: safe_action.to_owned(),
        offer_retry,
        offer_undo,
    }
}

/// Filter streamed tool output and retry messages before they reach the
/// product: drop source lines, managed paths, stack frames and raw payloads.
pub fn filter_streamed_output(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let hidden = line.starts_with(' ')
            || line.starts_with('\t')
            || trimmed.is_empty()
            || trimmed.starts_with("at ")
            || trimmed.starts_with("Error:")
            || trimmed.starts_with("function ")
            || trimmed.starts_with("var ")
            || trimmed.starts_with("let ")
            || trimmed.starts_with("const ")
            || trimmed.starts_with("return ")
            || trimmed.contains(".cadpad/generators/")
            || trimmed.contains("\\")
            || trimmed.contains("://")
            || trimmed.starts_with('{')
            || trimmed.starts_with('[');
        if !hidden {
            kept.push(line.to_owned());
        }
    }
    if kept.len() > 8 {
        kept.truncate(8);
    }
    kept.join("\n")
}

fn example_value(param: &registry::ParamSpec) -> serde_json::Value {
    if let Some(default) = param.default
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(default)
    {
        return value;
    }
    let ty = serde_json::to_value(param.ty)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    match ty.as_str() {
        "length" | "angle" | "scalar" => serde_json::json!(10.0),
        "count" => serde_json::json!(3),
        "lengths" => serde_json::json!([10.0, 20.0]),
        "lengths3" => serde_json::json!([0.0, 0.0, 0.0]),
        "angles3" => serde_json::json!([0.0, 0.0, 0.0]),
        "bool" => serde_json::json!(true),
        "unit_vector" => serde_json::json!([0.0, 0.0, 1.0]),
        "axis" => serde_json::json!("z"),
        "anchor" => serde_json::json!("center"),
        "edge_selector" => serde_json::json!("all"),
        "text" => serde_json::json!(""),
        "profile" => serde_json::json!({"kind":"rectangle","size":[20.0,10.0]}),
        "path" => serde_json::json!({"kind":"polyline","points":[[0.0,0.0,0.0],[0.0,0.0,10.0]]}),
        "sections" => serde_json::json!([
            {"profile":{"kind":"rectangle","size":[20.0,10.0]},"at":[0.0,0.0,0.0]},
            {"profile":{"kind":"rectangle","size":[10.0,5.0]},"at":[0.0,0.0,10.0]}
        ]),
        _ => serde_json::Value::Null,
    }
}

pub fn capabilities() -> serde_json::Value {
    let mut capabilities = registry::capabilities();
    if let Some(object) = capabilities.as_object_mut() {
        if let Some(operations) = object
            .get_mut("operations")
            .and_then(serde_json::Value::as_array_mut)
        {
            for operation in operations {
                let Some(kind) = operation
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                let params = operation
                    .get("params")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut example = serde_json::Map::new();
                for param in &params {
                    if param
                        .get("required")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                        && let Some(name) = param.get("name").and_then(serde_json::Value::as_str)
                    {
                        let sample = registry::operation(&kind)
                            .and_then(|spec| registry::param(spec, name))
                            .map(example_value)
                            .unwrap_or(serde_json::Value::Null);
                        example.insert(name.to_owned(), sample);
                    }
                }
                if let Some(map) = operation.as_object_mut() {
                    map.insert("policy".into(), serde_json::json!({
                        "execution": "isolated_native_worker",
                        "mutation": "revision_checked_draft",
                        "cancellation": true,
                        "requires_valid_solid": !matches!(kind.as_str(), "transform"),
                        "published_roles": map.get("roles").cloned().unwrap_or(serde_json::json!([])),
                        "error_codes": ["INVALID_PARAMETER","UNSUPPORTED_OPERATION","MISSING_PARAMETER","INVALID_EDIT"]
                    }));
                    map.insert(
                        "examples".into(),
                        serde_json::json!([
                            {"params": serde_json::Value::Object(example)}
                        ]),
                    );
                }
            }
        }
        object.insert("generators".into(), generator::capabilities());
        object.insert("generator_examples".into(), generator::examples());
        object.insert("runtime".into(), generator::runtime_decision());
        object.insert("reference_slots".into(), doc::reference_slots());
        object.insert("multi_body".into(), doc::multi_body_contract());
        object.insert(
            "storage".into(),
            serde_json::json!({
                "managed_store": generator::MANAGED_DIRECTORY,
                "naming": "<sha256>.js",
                "rejects": ["inline_code", "arbitrary_path", "remote_source", "unknown_field"],
                "approval": "bound to source digest and runtime; stored outside the document"
            }),
        );
        object.insert(
            "versions".into(),
            serde_json::json!({
                "document": doc::VERSION,
                "operation": registry::OP_VERSION,
                "generator_api": generator::GENERATOR_API_VERSION,
                "worker_protocol": PROTOCOL,
                "plan": doc::PLAN_VERSION,
                "kernel": doc::KERNEL_ID,
                "runtime": generator::RUNTIME_ID
            }),
        );
        object.insert(
            "limits".into(),
            serde_json::json!({
                "document_bytes": doc::MAX_DOCUMENT_BYTES,
                "parts": doc::MAX_PARTS,
                "features_per_part": doc::MAX_FEATURES,
                "occurrences": doc::MAX_OCCURRENCES,
                "parameters": expr::MAX_PARAMETERS,
                "expression_bytes": expr::MAX_EXPRESSION_BYTES,
                "expression_list_values": expr::MAX_LIST_LEN,
                "expression_count": expr::MAX_COUNT,
                "generator_source_bytes": generator::MAX_SOURCE_BYTES,
                "generator_steps": generator::MAX_STEPS,
                "generator_generated_features": generator::MAX_GENERATED_FEATURES,
                "worker_metadata_bytes": crate::worker::MAX_METADATA_BYTES
            }),
        );
        object.insert("execution_policy".into(), serde_json::json!({
            "native_documents_never_execute_python": true,
            "generated_logic": "bounded deterministic synchronous subset; no ambient capabilities",
            "generated_geometry": "disposable cache; authored definitions and bindings only",
            "export": "committed valid revision only; stale drafts are blocked",
            "approval": "inspect_only until source+pinned API approved; approval stored outside the document"
        }));
    }
    capabilities
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_failures_map_to_feature_cause_and_a_safe_action() {
        let error = crate::Error::domain(
            "SOURCE_DIGEST_MISMATCH",
            "Generator `gen:blade` source `.cadpad/generators/abc.js` changed",
        );
        let explanation = explain(&error, Some("Blades"));
        assert_eq!(explanation.feature.as_deref(), Some("Blades"));
        assert!(explanation.cause.contains("changed after it was approved"));
        assert!(explanation.safe_action.contains("allow regeneration"));
        assert!(explanation.offer_undo);
        let unknown = crate::Error::domain("SOMETHING_NEW", "unexpected");
        let explanation = explain(&unknown, None);
        assert!(explanation.cause.contains("could not be confirmed"));
        assert!(explanation.offer_retry && explanation.offer_undo);
        assert!(explanation.safe_action.contains("Retry or undo"));
        // Streamed output is filtered before it reaches the product.
        let streamed = "Blades could not be rebuilt.\n    const p = cad.polar(1, 2, [0, 0]);\n  at Runtime (gen.js:3)\n.cadpad/generators/abc.js\nRetry or undo.";
        let filtered = filter_streamed_output(streamed);
        assert!(filtered.contains("Blades could not be rebuilt."));
        assert!(filtered.contains("Retry or undo."));
        assert!(!filtered.contains("cad.polar"));
        assert!(!filtered.contains(".cadpad/generators"));
        assert!(!filtered.contains("Runtime"));
    }
}
