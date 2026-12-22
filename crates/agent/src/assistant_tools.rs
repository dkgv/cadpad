//! Per-turn provider catalog. The core dispatcher and MCP contract stay unchanged.
use cadpad_core::{
    Error, Result,
    tools::{self, ToolSpec},
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const LOAD: &str = "load_tools";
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
];

pub struct Catalog {
    loaded: HashSet<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            loaded: HashSet::new(),
        }
    }
}

impl Catalog {
    pub fn definitions(&self) -> Vec<ToolSpec> {
        let mut active = Vec::new();
        let mut deferred = Vec::new();
        for tool in tools::definitions_ref() {
            if INITIAL.contains(&tool.name.as_str()) || self.loaded.contains(&tool.name) {
                active.push(ToolSpec {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                    output_schema: None,
                    mcp_output_schema: None,
                    execution_policy: None,
                    limits: None,
                    examples: None,
                });
            } else {
                deferred.push(&tool.name);
            }
        }
        if !deferred.is_empty() {
            active.push(ToolSpec {
                name: LOAD.into(),
                description: "Enable additional tools for the rest of this turn. Request only the exact names needed together. Call them on the next round.".into(),
                input_schema: json!({"type":"object","additionalProperties":false,"required":["names"],
                    "properties":{"names":{"type":"array","minItems":1,"items":{"type":"string","enum":deferred}}}}),
                output_schema: None,
                mcp_output_schema: None,
                execution_policy: None,
                limits: None,
                examples: None,
            });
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
        assert!(bytes < 25000);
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
        assert!(names.contains(&json!("search_source")));
        for removed in ["update_source", "find_symbol", "apply_python_mesh_step"] {
            assert!(!names.contains(&json!(removed)));
            assert!(tools::definition(removed).is_none());
        }
    }

    #[test]
    fn loading_is_atomic_selective_and_scoped_to_one_turn() {
        let mut catalog = Catalog::default();
        for input in [
            json!({"names":[]}),
            json!({"names":["search_source","unknown"]}),
            json!({"names":"build"}),
        ] {
            assert!(catalog.load(input).is_err());
        }
        catalog
            .load(json!({"names":["search_source","build","build"]}))
            .unwrap();
        let active = catalog.definitions();
        assert_eq!(active.len(), INITIAL.len() + 3);
        for name in ["search_source", "build"] {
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
