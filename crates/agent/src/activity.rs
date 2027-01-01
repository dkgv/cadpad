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
    let content = tool_result_text(&value["content"]);
    let raw = value["message"]
        .as_str()
        .or_else(|| value["error"]["message"].as_str())
        .or_else(|| value["error"].as_str())
        .or_else(|| value["failure"]["message"].as_str())
        .or_else(|| value["failure"].as_str())
        .or_else(|| value["observed_job"]["diagnostics"]["message"].as_str())
        .or_else(|| value["diagnostics"]["message"].as_str())
        .or(content.as_deref())
        .filter(|text| !text.trim().is_empty())?;
    // Claude Code returns a tool error as its JSON text. Read the message inside
    // it, which still goes through the hygiene check below.
    if content.as_deref() == Some(raw)
        && let Ok(inner @ Value::Object(_)) = serde_json::from_str::<Value>(raw)
        && let Some(message) = tool_error_message(&inner)
    {
        return Some(message);
    }
    let raw = hygiene_error_message(raw);
    let details = value
        .get("details")
        .or_else(|| value.pointer("/error/details"))
        .or_else(|| value.pointer("/diagnostics/details"));
    let subjects = ["part", "feature", "parameter"]
        .iter()
        .filter_map(|key| details?.get(*key)?.as_str())
        .collect::<Vec<_>>();
    if subjects.is_empty() {
        return Some(bound_error_message(&raw));
    }
    Some(bound_error_message(&format!(
        "{raw} ({})",
        subjects.join(", ")
    )))
}

/// Text of a tool result, given as a string or as a list of content blocks.
fn tool_result_text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    let blocks = content.as_array()?;
    let text: Vec<&str> = blocks
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect();
    Some(text.join("\n"))
}

/// M07 log hygiene: a chat/activity error never shows stack traces, source
/// snippets or geometry vertex literals. Pick the human-readable diagnostic
/// line and reject anything that looks like code or coordinate data.
pub fn hygiene_error_message(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let is_frame = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("traceback (most recent call last)")
            || lower.starts_with("file \"")
            || lower.starts_with("at ")
            || lower.starts_with("error[e")
            || lower.starts_with("thread '")
            || line.contains("panicked at")
            || line.starts_with("-->")
            || line.starts_with('^')
            || line.starts_with('|')
    };
    let chosen = if lines.iter().any(|line| is_frame(line)) {
        lines
            .iter()
            .rev()
            .copied()
            .find(|line| !is_frame(line))
            .unwrap_or("")
    } else {
        lines[0]
    };
    if looks_like_source(chosen) || looks_like_geometry_vertices(chosen) {
        return "Model or tool error details withheld".into();
    }
    chosen.to_owned()
}

fn looks_like_source(line: &str) -> bool {
    let trimmed = line.trim_start();
    [
        "def ",
        "class ",
        "function ",
        "const ",
        "let ",
        "var ",
        "import ",
        "from ",
        "return ",
        "if ",
        "for (",
        "while ",
        "cad.",
        "<script",
        "{\"",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

fn looks_like_geometry_vertices(line: &str) -> bool {
    if !line.contains('[') || !line.contains(',') {
        return false;
    }
    let mut numbers = 0usize;
    let mut in_number = false;
    for ch in line.chars() {
        if ch.is_ascii_digit() {
            if !in_number {
                numbers += 1;
                in_number = true;
            }
        } else if ch == '.' && in_number {
            continue;
        } else {
            in_number = false;
        }
    }
    numbers >= 6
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
        "native_schema" => Described {
            label: Some("Reading the native operation schema".into()),
            detail: named(input, &["operation"]),
        },
        "get_native_document" => Described {
            label: Some("Reading the native model".into()),
            detail: named(input, &["feature", "occurrence", "part", "parameter"]),
        },
        "native_graph" => Described {
            label: Some("Reading the native dependency graph".into()),
            detail: None,
        },
        "edit_native" => edit_native(input),
        "author_generator" => Described {
            label: Some("Creating a generated feature".into()),
            detail: input
                .and_then(|input| input.get("name"))
                .and_then(Value::as_str)
                .map(|name| name.trim_start_matches("gen:").to_owned()),
        },
        "inspect" => inspect(input),
        "list_feature_faces" => detail(named(input, &["feature", "instance_id"])),
        "set_parameter" => detail(named(input, &["parameter_id"])),
        "search_source" => detail(text(input, "query").map(|query| {
            // Searches of a model file quote its JSON; the quotes only add noise.
            let bare = query.replace(['"', '\\'], "");
            clamp(if bare.trim().is_empty() { query } else { &bare }, 48)
        })),
        "list_model_versions" => detail(text(input, "path").map(|path| clamp(path, 96))),
        "open_native_model" => detail(text(input, "path").map(|path| clamp(path, 96))),
        "capture_views" => detail(
            input
                .and_then(|input| input.get("views")?.as_array())
                .map(|views| {
                    let names = views.iter().filter_map(Value::as_str).collect::<Vec<_>>();
                    clamp(&names.join(", "), 96)
                })
                .filter(|names| !names.is_empty()),
        ),
        "point_out" => detail(
            input
                .and_then(|input| input.get("marks")?.as_array())
                .map(|marks| {
                    let labels = marks.iter().filter_map(|mark| mark["label"].as_str());
                    clamp(&labels.collect::<Vec<_>>().join(", "), 96)
                })
                .filter(|labels| !labels.is_empty()),
        ),
        "show_motion" => detail(
            text(input, "title")
                .map(|title| clamp(title, 96))
                .filter(|title| !title.is_empty()),
        ),
        "check_interference" => detail(interference_pairs(input)),
        _ => Described::default(),
    }
}

/// Keeps the tool's default label.
fn detail(detail: Option<String>) -> Described {
    Described {
        label: None,
        detail,
    }
}

fn text<'a>(input: Option<&'a Value>, key: &str) -> Option<&'a str> {
    input?
        .get(key)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
}

/// The first of these inputs that is set, as a readable name.
fn named(input: Option<&Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| text(input, key)).map(readable)
}

/// `feat:skin_0/side` reads as `skin 0 side`. The author chose these names, so
/// they say what a call is about; opaque IDs are never passed here.
fn readable(id: &str) -> String {
    let name = ["feat:", "occ:", "part:", "param:", "gen:"]
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix))
        .unwrap_or(id);
    clamp(&name.replace(['_', '/'], " "), 64)
}

fn interference_pairs(input: Option<&Value>) -> Option<String> {
    let pairs = input?.get("pairs")?.as_array()?;
    match pairs.as_slice() {
        [] => None,
        [pair] => Some(format!(
            "{} and {}",
            readable(pair.get(0)?.as_str()?),
            readable(pair.get(1)?.as_str()?)
        )),
        pairs => Some(format!("{} pairs", pairs.len())),
    }
}

fn edit_native(input: Option<&Value>) -> Described {
    let edit = input.and_then(|input| input.get("edit"));
    let kind = edit
        .and_then(|edit| edit.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("edit");
    let label = match kind {
        "set_parameter" => "Updating a native parameter",
        "add_feature" => "Adding a native feature",
        "update_feature" => "Updating a native feature",
        "remove_feature" => "Removing a native feature",
        "suppress_feature" => "Suppressing a native feature",
        "reorder_feature" => "Reordering native features",
        "rename_part" => "Renaming a native part",
        "set_material" => "Updating a material",
        "set_part_material" => "Changing a part's material",
        "set_description" => "Updating the model description",
        "set_based_on" => "Recording the file the model was remade from",
        "set_reference" => "Repairing a native reference",
        "add_occurrence" | "update_occurrence" | "remove_occurrence" | "duplicate_occurrence" => {
            "Editing a native occurrence"
        }
        "add_part" | "remove_part" | "duplicate_part" => "Editing a native part",
        "set_annotations" => "Updating native annotations",
        "set_mates" => "Updating native mates",
        _ => "Editing the native model",
    };
    let detail = edit.and_then(|edit| {
        edit.get("feature")
            .and_then(|feature| feature.as_str().or_else(|| feature.get("id")?.as_str()))
            .or_else(|| edit.get("name").and_then(Value::as_str))
            .or_else(|| edit.get("part").and_then(Value::as_str))
            .map(readable)
    });
    Described {
        label: Some(label.into()),
        detail,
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
        "draft_requirement" => input
            .and_then(|input| input.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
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

fn inspect(input: Option<&Value>) -> Described {
    let count = input
        .and_then(|input| input.get("entities"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if count == 0 {
        return Described::default();
    }
    // Entity numbers mean nothing to the user; the part they are on does.
    let mut parts = input
        .and_then(|input| input.get("entities"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entity| entity.get("instance_id")?.as_str())
        .collect::<Vec<_>>();
    parts.sort_unstable();
    parts.dedup();
    let on = match parts.as_slice() {
        [part] => format!(" on {}", readable(part)),
        _ => String::new(),
    };
    Described {
        label: None,
        detail: Some(match count {
            1 => format!("1 entity{on}"),
            count => format!("{count} entities{on}"),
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
    fn repeated_reads_say_what_each_one_is_about() {
        let detail = |tool: &str, input: Value| describe(tool, Some(&input)).detail;
        let ids = json!({"workspace_id": "5d6072bc-434a", "revision": "86b292cb-3e98"});
        for tool in [
            "get_native_document",
            "list_feature_faces",
            "check_interference",
        ] {
            assert_eq!(
                detail(tool, ids.clone()),
                None,
                "{tool} never shows opaque IDs"
            );
        }
        for (tool, input, expected) in [
            (
                "get_native_document",
                json!({"feature": "feat:skin_5"}),
                "skin 5",
            ),
            (
                "get_native_document",
                json!({"occurrence": "occ:fixed_jaw"}),
                "fixed jaw",
            ),
            (
                "list_feature_faces",
                json!({"feature": "feat:skin_0/side", "instance_id": "jaw"}),
                "skin 0 side",
            ),
            (
                "search_source",
                json!({"query": "\"material\":"}),
                "material:",
            ),
            (
                "check_interference",
                json!({"pairs": [["lever", "post"]]}),
                "lever and post",
            ),
            (
                "check_interference",
                json!({"pairs": [["a", "b"], ["a", "c"]]}),
                "2 pairs",
            ),
            (
                "capture_views",
                json!({"views": ["iso", "top"]}),
                "iso, top",
            ),
            (
                "inspect",
                json!({"entities": [{"entity_id": "face:1", "instance_id": "moving_jaw"}]}),
                "1 entity on moving jaw",
            ),
        ] {
            assert_eq!(detail(tool, input).as_deref(), Some(expected), "{tool}");
        }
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
        assert_eq!(
            tool_error_message(&json!({
                "message": "Unknown feature `feat:hole`",
                "details": {"part": "part:plate", "feature": "feat:hole", "repair": ["native_graph"]}
            }))
            .as_deref(),
            Some("Unknown feature `feat:hole` (part:plate, feat:hole)")
        );
        let error = json!({
            "code": "INVALID_REQUEST", "details": null, "message": "Unknown source file"
        })
        .to_string();
        for content in [json!(error), json!([{"type": "text", "text": error}])] {
            assert_eq!(
                tool_error_message(&json!({"type": "tool_result", "content": content})).as_deref(),
                Some("Unknown source file")
            );
        }
        // Source inside the JSON text is still withheld.
        let source = json!({"message": "def build(context):"}).to_string();
        assert_eq!(
            tool_error_message(&json!({"content": source})).as_deref(),
            Some("Model or tool error details withheld")
        );
        let long = "x".repeat(260);
        assert_eq!(
            tool_error_message(&json!({"message": long}))
                .unwrap()
                .chars()
                .count(),
            201
        );
    }

    #[test]
    fn native_edits_name_the_feature_in_activity() {
        let described = describe(
            "edit_native",
            Some(&json!({
                "edit": {"kind": "update_feature", "part": "part:plate", "feature": "feat:hole"}
            })),
        );
        assert_eq!(
            described.label.as_deref(),
            Some("Updating a native feature")
        );
        assert_eq!(described.detail.as_deref(), Some("hole"));
    }

    #[test]
    fn log_hygiene_drops_stack_traces_source_and_geometry_vertices() {
        let traceback = "Traceback (most recent call last):\n  File \"model.py\", line 3, in build\n    return cad.emit(...)\nRuntimeError: Unknown feature `feat:hole`";
        assert_eq!(
            tool_error_message(&json!({"message": traceback})).as_deref(),
            Some("RuntimeError: Unknown feature `feat:hole`")
        );
        assert_eq!(
            tool_error_message(&json!({"message": "def build(context):\n    return 1"})).as_deref(),
            Some("Model or tool error details withheld")
        );
        let vertices = "vertices: [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]]";
        assert_eq!(
            tool_error_message(&json!({"message": vertices})).as_deref(),
            Some("Model or tool error details withheld")
        );
        // A normal measured failure keeps its message.
        assert_eq!(
            tool_error_message(&json!({"message": "Radius 2.5 mm is too small"})).as_deref(),
            Some("Radius 2.5 mm is too small")
        );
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
