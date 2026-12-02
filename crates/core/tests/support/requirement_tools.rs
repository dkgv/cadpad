//! Requirement tool calls for tests written as `{"action": ...}` commands:
//! the explicitly named tool and its arguments.
use serde_json::{Value, json};

/// The requirement tool `command` stands for, with its arguments.
pub fn requirement_tool(
    workspace: &str,
    expected_catalog: Option<&str>,
    command: Value,
) -> (&'static str, Value) {
    let mut args = command.as_object().cloned().unwrap_or_default();
    let action = args.remove("action");
    let tool = match action.as_ref().and_then(Value::as_str) {
        Some("list") => "list_requirements",
        Some("library") => "get_requirement_library",
        Some("schema") => "get_requirement_schema",
        Some("compile") => "compile_requirement",
        Some("save") => "save_requirement_draft",
        Some("run") => "run_requirement",
        Some("start_run") => "start_requirement_run",
        Some("cancel_run") => "cancel_requirement_run",
        other => panic!("not a requirement command: {other:?}"),
    };
    args.insert("workspace_id".into(), json!(workspace));
    if let Some(expected) = expected_catalog
        && tool == "save_requirement_draft"
    {
        args.insert("expected_catalog".into(), json!(expected));
    }
    (tool, Value::Object(args))
}
