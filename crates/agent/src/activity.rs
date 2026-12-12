//! Human-readable labels for tool activity. Emitters pass the tool input so a
//! step can say what a call is doing, not just which tool it uses.
use serde_json::Value;

#[derive(Default)]
pub struct Described {
    /// A more specific label than the tool's generic default.
    pub label: Option<String>,
    /// Secondary text shown under the label: a requirement name, source path.
    pub detail: Option<String>,
}

const ERROR_MESSAGE_CHARS: usize = 200;

/// One-line failure text for the chat step list. Prefer structured tool/domain
/// messages; fall back to a few common CLI/MCP shapes.
pub fn tool_error_message(value: &Value) -> Option<String> {
    let raw = value["message"]
        .as_str()
        .or_else(|| value["error"]["message"].as_str())
        .or_else(|| value["error"].as_str())
        .or_else(|| value["failure"]["message"].as_str())
        .or_else(|| value["failure"].as_str())
        .or_else(|| value["observed_job"]["diagnostics"]["message"].as_str())
        .or_else(|| value["diagnostics"]["message"].as_str())
        .or_else(|| value["content"].as_str())
        .filter(|text| !text.trim().is_empty())?;
    Some(bound_error_message(raw))
}

fn bound_error_message(raw: &str) -> String {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= ERROR_MESSAGE_CHARS {
        return clean;
    }
    format!(
        "{}…",
        clean.chars().take(ERROR_MESSAGE_CHARS).collect::<String>()
    )
}

/// Describe one tool call. Unknown tools and inputs keep the default label.
pub fn describe(tool: &str, input: Option<&Value>) -> Described {
    match tool {
        "list_requirements"
        | "get_requirement_library"
        | "get_requirement_schema"
        | "draft_requirement"
        | "compile_requirement"
        | "save_requirement_draft"
        | "run_requirement"
        | "start_requirement_run"
        | "cancel_requirement_run"
        | "list_placements"
        | "suggest_placements"
        | "start_placement_search"
        | "get_placement_search"
        | "cancel_placement_search"
        | "inspect_placement_selection"
        | "inspect_assembly_pose"
        | "place_model"
        | "remove_placement"
        | "describe_model_faces"
        | "find_model_face"
        | "list_checks_between_models" => requirement(tool, input),
        "read_source" => read_source(input),
        "update_source" => update_source(input),
        "inspect" => inspect(input),
        _ => Described::default(),
    }
}

fn requirement(tool: &str, input: Option<&Value>) -> Described {
    let label = match tool {
        "list_requirements" => "Reading requirements",
        "get_requirement_library" => "Reading the requirement library",
        "get_requirement_schema" => "Reading the requirement schema",
        "draft_requirement" => "Preparing a requirement draft",
        "compile_requirement" => "Compiling a requirement",
        "save_requirement_draft" => "Saving a requirement draft",
        "run_requirement" | "start_requirement_run" => "Running a requirement",
        "list_placements" => "Reading placements",
        "suggest_placements" => "Finding placements",
        "start_placement_search" => "Starting placement search",
        "get_placement_search" => "Checking placement search",
        "cancel_placement_search" => "Cancelling placement search",
        "inspect_placement_selection" => "Inspecting selected faces",
        "inspect_assembly_pose" => "Checking the assembly pose",
        "place_model" => "Placing a model",
        "remove_placement" => "Removing a placement",
        "describe_model_faces" => "Reading a model's faces",
        "find_model_face" => "Finding the selected face",
        "list_checks_between_models" => "Checking what can be checked",
        _ => "Cancelling a requirement run",
    };
    let detail = match tool {
        "draft_requirement" => input.and_then(|input| input.get("name")).and_then(Value::as_str).map(str::to_owned),
        "compile_requirement" | "save_requirement_draft" => input
            .and_then(|input| input.get("ir"))
            .and_then(requirement_summary),
        "run_requirement" | "start_requirement_run" => input
            .and_then(|input| input.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    };
    Described {
        label: Some(label.into()),
        detail,
    }
}

fn requirement_summary(ir: &Value) -> Option<String> {
    let name = ir
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let claims = ir
        .get("claims")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let mut parts = Vec::new();
    if let Some(name) = name {
        parts.push(clamp(name, 64));
    }
    parts.push(match claims {
        1 => "1 claim".into(),
        count => format!("{count} claims"),
    });
    Some(parts.join(" · "))
}

fn read_source(input: Option<&Value>) -> Described {
    let Some(input) = input else {
        return Described::default();
    };
    let Some(path) = input.get("path").and_then(Value::as_str) else {
        return Described::default();
    };
    let mut detail = clamp(path, 96);
    if let Some(line) = input.get("start_line").and_then(Value::as_u64) {
        detail.push_str(&format!(" · from line {line}"));
    } else if input.get("paged").and_then(Value::as_bool) == Some(true) {
        detail.push_str(" · first page");
    }
    Described {
        label: None,
        detail: Some(detail),
    }
}

fn update_source(input: Option<&Value>) -> Described {
    let count = input
        .and_then(|input| input.get("changes"))
        .and_then(Value::as_object)
        .map(|changes| changes.len())
        .unwrap_or(0);
    if count == 0 {
        return Described::default();
    }
    Described {
        label: None,
        detail: Some(match count {
            1 => "1 file".into(),
            count => format!("{count} files"),
        }),
    }
}

fn inspect(input: Option<&Value>) -> Described {
    let count = input
        .and_then(|input| input.get("entities"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if count == 0 {
        return Described::default();
    }
    Described {
        label: None,
        detail: Some(match count {
            1 => "1 entity".into(),
            count => format!("{count} entities"),
        }),
    }
}

fn clamp(text: &str, max: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        return clean;
    }
    let mut out = clean
        .chars()
        .take(max.saturating_sub(1))
        .collect::<String>();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requirement_tools_get_specific_labels() {
        let compile = json!({"ir": {"name": "Frame attachment", "claims": [{}, {}]}});
        let described = describe("compile_requirement", Some(&compile));
        assert_eq!(described.label.as_deref(), Some("Compiling a requirement"));
        assert_eq!(
            described.detail.as_deref(),
            Some("Frame attachment · 2 claims")
        );
        assert_eq!(
            describe("list_requirements", Some(&json!({})))
                .label
                .as_deref(),
            Some("Reading requirements")
        );
        let run = describe("start_requirement_run", Some(&json!({"id": "lid-clear"})));
        assert_eq!(run.label.as_deref(), Some("Running a requirement"));
        assert_eq!(run.detail.as_deref(), Some("lid-clear"));
    }

    #[test]
    fn malformed_requirement_input_keeps_the_label_without_detail() {
        let described = describe("save_requirement_draft", Some(&json!({})));
        assert_eq!(
            described.label.as_deref(),
            Some("Saving a requirement draft")
        );
        assert!(described.detail.is_none());
    }

    #[test]
    fn tool_error_messages_prefer_domain_text_and_stay_one_line() {
        assert_eq!(
            tool_error_message(&json!({
                "code": "UNSUPPORTED_EDIT",
                "message": "Mesh edit 1: that surface cannot take this edit"
            }))
            .as_deref(),
            Some("Mesh edit 1: that surface cannot take this edit")
        );
        assert_eq!(
            tool_error_message(&json!({
                "observed_job": {"diagnostics": {"message": "Syntax error in model.py"}}
            }))
            .as_deref(),
            Some("Syntax error in model.py")
        );
        let long = "x".repeat(260);
        assert_eq!(tool_error_message(&json!({"message": long})).unwrap().chars().count(), 201);
    }

    #[test]
    fn source_paths_and_counts_are_bounded_details() {
        let described = describe(
            "read_source",
            Some(&json!({"path": "parts/frame.py", "start_line": 12})),
        );
        assert!(described.label.is_none());
        assert_eq!(
            described.detail.as_deref(),
            Some("parts/frame.py · from line 12")
        );

        let long = "x".repeat(200);
        let described = describe("read_source", Some(&json!({"path": long})));
        assert!(described.detail.unwrap().chars().count() <= 96);
    }
}
