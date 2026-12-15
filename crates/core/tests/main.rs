//! All cadpad-core integration tests, compiled as one binary.
//! Each file in this directory is a module; test names are `<file>::<test>`.

// Shared helpers, declared once here so every module can `use crate::…`.
#[cfg(target_os = "macos")]
#[path = "../examples/support/friction.rs"]
mod friction;
#[cfg(target_os = "macos")]
#[path = "../examples/support/hinge.rs"]
mod hinge;
#[cfg(target_os = "macos")]
#[path = "../examples/support/linkage.rs"]
mod linkage;
#[path = "support/motion_calls.rs"]
mod motion_calls;
#[path = "support/native_document.rs"]
mod native_document;
#[cfg(target_os = "macos")]
#[path = "../examples/support/pendulum.rs"]
mod pendulum;
#[cfg(target_os = "macos")]
#[path = "../examples/support/physics.rs"]
mod physics;
#[path = "support/published_fixture.rs"]
mod published_fixture;
#[path = "support/requirement_tools.rs"]
mod requirement_tools;
#[cfg(target_os = "macos")]
#[path = "../examples/support/stack.rs"]
mod stack;

mod annotations;
mod artifacts;
mod cache;
mod cache_buffers;
mod cadpack;
mod closure_dynamics;
mod collision;
mod collision_integration;
mod constraint_integration;
mod constraints;
mod construction;
mod containment;
mod display_reuse;
mod dynamics;
mod dynamics_integration;
mod friction_reference;
mod geometry_cache;
mod geometry_contracts;
mod hinge_reference;
mod kinematics;
mod linkage_reference;
mod malformed_projects;
mod mesh_edit_steps;
mod mesh_extend_edits;
mod mesh_reconcile;
mod mesh_selection_edits;
mod mesh_source_snapshot;
mod mesh_step_edits;
mod motion;
mod native_assembly;
mod native_modeling;
mod native_research;
mod origins;
mod output_contracts;
mod path_integration;
mod paths;
mod pendulum_reference;
mod physics_reference;
mod playback;
mod project_contracts;
mod project_entry;
mod procedural_fixtures;
mod projects;
mod published_fixtures;
mod recovery;
mod requirements_compile;
mod requirements_diagnostics;
mod requirements_dispatch;
mod requirements_evaluate;
mod requirements_expand;
mod requirements_ir;
mod requirements_provenance_approval;
mod requirements_runs;
mod requirements_tool;
mod runtime;
mod stack_reference;
mod stl_quality;
mod tools;
mod transactions;
mod views;
mod worker_cache;
mod worker_lifecycle;
mod worker_limits;
