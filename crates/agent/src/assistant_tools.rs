//! Per-turn provider catalog. The core dispatcher and MCP contract stay unchanged.
use crate::plan::{self, TurnMode};
use cadpad_core::{
    Error, Result,
    tools::{self, ToolSpec},
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const LOAD: &str = "load_tools";
/// Offered from the start: what most turns need, plus small tools chats often
/// went on to load. A changed tool list makes the provider read the whole
/// prompt uncached, so a tool belongs here once it is commonly loaded.
const INITIAL: &[&str] = &[
    "get_project",
    "get_selection",
    "native_schema",
    "native_graph",
    "get_native_document",
    "open_native_model",
    "create_native_model",
    "edit_native",
    "get_job",
    "inspect",
    "list_feature_faces",
    "capture_views",
    "point_out",
    "compare_views",
    "check_interference",
    "read_source",
    "search_source",
    "open_model",
    "get_motion",
    "build",
    "undo",
    "redraw_canvas",
    "check_printability",
];

/// Everything a planning turn may call. A tool that is not listed is blocked,
/// so a new tool cannot change the model from a planning turn by default.
const PLANNING: &[&str] = &[
    "get_project",
    "get_selection",
    "native_schema",
    "native_graph",
    "get_native_document",
    "read_source",
    "search_source",
    "inspect",
    "list_feature_faces",
    "trace_part_source",
    "trace_mesh_edges",
    "capture_views",
    "point_out",
    "show_motion",
    "find_connections",
    "check_interference",
    "check_printability",
    "get_motion",
    "list_requirements",
    "get_requirement_library",
    "list_placements",
    "describe_model_faces",
    "open_export_dialog",
    "list_model_versions",
    "open_model_version",
];

/// Whether a tool only looks at the project.
pub fn read_only(name: &str) -> bool {
    PLANNING.contains(&tools::canonical_name(name))
}

/// Refuse a call that a planning turn may not make.
pub fn check_planning(name: &str) -> Result<()> {
    if read_only(name) {
        return Ok(());
    }
    Err(Error::domain(
        "PLANNING_READ_ONLY",
        format!(
            "{name} is not available while planning. Put this work in a plan step and call submit_plan"
        ),
    ))
}

#[derive(Default)]
pub struct Catalog {
    loaded: HashSet<String>,
    mode: TurnMode,
}

fn spec(name: &str, description: &str, input_schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema,
        output_schema: None,
        mcp_output_schema: None,
        execution_policy: None,
        limits: None,
        examples: None,
    }
}

impl Catalog {
    pub fn new(mode: TurnMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    fn allows(&self, name: &str) -> bool {
        self.mode != TurnMode::Plan || check_planning(name).is_ok()
    }

    pub fn definitions(&self) -> Vec<ToolSpec> {
        let mut active = Vec::new();
        let mut deferred = Vec::new();
        match self.mode {
            TurnMode::Plan => active.push(spec(
                plan::SUBMIT,
                "Submit the plan for the user to review, or replace the one in this chat. Changes nothing in the model.",
                plan::submit_schema(),
            )),
            TurnMode::PlanStep { .. } => active.push(spec(
                plan::FINISH,
                "Report how this plan step ended. Call it once, after the last build and measurement.",
                plan::finish_schema(),
            )),
            TurnMode::Compact => return vec![],
            TurnMode::Normal => {}
        }
        for tool in tools::definitions_ref() {
            if !self.allows(&tool.name) {
                continue;
            }
            if INITIAL.contains(&tool.name.as_str()) || self.loaded.contains(&tool.name) {
                active.push(spec(
                    &tool.name,
                    &tool.description,
                    tool.input_schema.clone(),
                ));
            } else {
                deferred.push(&tool.name);
            }
        }
        if !deferred.is_empty() {
            active.push(spec(
                LOAD,
                "Enable additional tools for the rest of this turn. Every call makes the whole conversation be read again at full price, so request all the names this task needs at once. Call them on the next round.",
                json!({"type":"object","additionalProperties":false,"required":["names"],
                    "properties":{"names":{"type":"array","minItems":1,"items":{"type":"string","enum":deferred}}}}),
            ));
        }
        active
    }

    pub fn load(&mut self, input: Value) -> Result<Value> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            names: Vec<String>,
        }
        let invalid = || {
            Error::domain(
                "INVALID_ARGUMENT",
                "Choose one or more exact tool names from load_tools",
            )
        };
        let Request { names } = serde_json::from_value(input).map_err(|_| invalid())?;
        if names.is_empty()
            || names
                .iter()
                .any(|name| tools::definition(name).is_none())
        {
            return Err(invalid());
        }
        if self.mode == TurnMode::Plan {
            names.iter().try_for_each(|name| check_planning(name))?;
        }
        self.loaded.extend(names.iter().cloned());
        Ok(json!({"enabled":names}))
    }

    pub fn mesh(&self) -> bool {
        self.loaded
            .iter()
            .any(|name| name.contains("mesh") || name == "resolve_builder_change")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_catalog_is_small_and_every_other_tool_is_discoverable() {
        let initial = Catalog::default().definitions();
        let bytes = serde_json::to_vec(&initial).unwrap().len();
        eprintln!("Initial tool bytes: {bytes}");
        assert!(bytes < 38000);
        let names = initial.last().unwrap().input_schema["properties"]["names"]["items"]["enum"]
            .as_array()
            .unwrap();
        for tool in tools::definitions_ref() {
            assert_ne!(
                initial.iter().any(|t| t.name == tool.name),
                names.contains(&json!(tool.name))
            );
        }
        assert!(initial.iter().any(|t| t.name == "edit_native"));
        assert!(names.contains(&json!("draft_requirement")));
        assert!(names.contains(&json!("export_stl")));
        for removed in ["update_source", "find_symbol", "apply_python_mesh_step"] {
            assert!(!names.contains(&json!(removed)));
            assert!(tools::definition(removed).is_none());
        }
    }

    #[test]
    fn planning_offers_and_loads_only_listed_tools() {
        for name in PLANNING {
            let tool = tools::definition(name).unwrap_or_else(|| panic!("{name} is unknown"));
            assert!(
                tool.execution_policy
                    .as_ref()
                    .is_none_or(|policy| policy["mutates_document"] == json!(false)),
                "{name}"
            );
        }
        let mut catalog = Catalog::new(TurnMode::Plan);
        let offered = catalog.definitions();
        assert!(offered.iter().any(|tool| tool.name == plan::SUBMIT));
        for tool in &offered {
            if tool.name != plan::SUBMIT && tool.name != LOAD {
                assert!(PLANNING.contains(&tool.name.as_str()), "{}", tool.name);
            }
        }
        let load = offered.iter().find(|tool| tool.name == LOAD).unwrap();
        for name in load.input_schema["properties"]["names"]["items"]["enum"]
            .as_array()
            .unwrap()
        {
            assert!(PLANNING.contains(&name.as_str().unwrap()), "{name}");
        }
        let error = catalog
            .load(json!({"names":["get_requirement_library","build"]}))
            .unwrap_err();
        assert_eq!(error.code(), "PLANNING_READ_ONLY");
        assert!(!catalog.definitions().iter().any(|t| t.name == "get_requirement_library"));
        catalog.load(json!({"names":["get_requirement_library"]})).unwrap();
        for blocked in ["edit_native", "build", "undo", "open_native_model", "export_stl", "not_a_tool"] {
            assert!(check_planning(blocked).is_err(), "{blocked}");
        }
        assert!(check_planning("capture_view").is_ok());
        let normal = Catalog::default().definitions();
        assert!(!normal.iter().any(|t| t.name == plan::SUBMIT || t.name == plan::FINISH));
    }

    #[test]
    fn loading_is_atomic_selective_and_scoped_to_one_turn() {
        let mut catalog = Catalog::default();
        for input in [
            json!({"names":[]}),
            json!({"names":["export_stl","unknown"]}),
            json!({"names":"build"}),
        ] {
            assert!(catalog.load(input).is_err());
        }
        catalog
            .load(json!({"names":["export_stl","redo","redo"]}))
            .unwrap();
        let active = catalog.definitions();
        assert_eq!(active.len(), INITIAL.len() + 3);
        for name in ["export_stl", "redo"] {
            let tool = active.iter().find(|t| t.name == name).unwrap();
            assert_eq!(
                tool.input_schema,
                tools::definition(name).unwrap().input_schema
            );
            assert!(tool.output_schema.is_none());
        }
        // A fresh catalog starts with the same initial tools only.
        let fresh = Catalog::default().definitions();
        assert_eq!(fresh.len(), INITIAL.len() + 1);
    }
}
