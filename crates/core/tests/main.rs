//! All cadpad-core integration tests, compiled as one binary.
//! Each file in this directory is a module; test names are `<file>::<test>`.

// Shared helpers, declared once here so every module can `use crate::…`.
#[path = "support/native_document.rs"]
mod native_document;
#[path = "support/requirement_tools.rs"]
mod requirement_tools;

mod artifacts;
mod cadpack;
mod closure_dynamics;
mod collision;
mod constraints;
mod dynamics;
mod export_changes;
mod kinematics;
mod malformed_projects;
mod mesh_edit_steps;
mod mesh_extend_edits;
mod mesh_models;
mod mesh_reconcile;
mod mesh_selection_edits;
mod mesh_step_edits;
mod motion_preview;
mod native_assembly;
mod native_modeling;
mod native_research;
mod output_contracts;
mod paths;
mod project_entry;
mod procedural_fixtures;
mod projects;
mod stringer_acceptance;
mod requirements_compile;
mod requirements_diagnostics;
mod requirements_evaluate;
mod requirements_expand;
mod requirements_ir;
mod requirements_tool;
mod runtime;
mod stl_quality;
mod tools;
mod views;
