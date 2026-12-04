//! Claims across separate model files, evaluated on meshes.
//!
//! A requirement that mentions two model files, STL or STEP ("the nut does
//! not overlap `screw.stl`") needs them placed together first. A STEP file
//! is placed through its tessellation ([`tessellate`]). Placements are
//! project-level records (`crate::placements`), shared by every requirement;
//! a requirement only refers to *placed instances*, by id, never by name.
//!
//! * [`world`]: the project's placements, reconciled and posed, attached to
//!   the compile snapshot.
//! * [`resolve`]: which instance a reference means, the compile diagnostics
//!   (`E_INSTANCE_AMBIGUOUS`, `E_INSTANCE_UNKNOWN`, `E_NEEDS_PLACEMENT`) and
//!   the status of requirements whose placements need attention.
//! * [`candidates`]: the engine's candidate placements between two models
//!   (or a model and a posed assembly), with stable ids, distinguishing
//!   facts and a check of the whole free range.
//! * [`motion`]: the free motion left by a placement's mates, and sampling it.
//! * [`eval`]: `placed_overlap` and `placed_clearance`, measured in Rust on
//!   the meshes with `crate::mates::measure`.
//! * [`commands`]: `list_placements`, `suggest_placements`, `place_model`,
//!   `remove_placement`.
//! * [`fixes`]: applying the user's choice of a placed copy to the saved
//!   draft, and the placement choices of a requirement without a stored fix.
//! * [`sync`]: bookkeeping after files change (`placements_changed`).
pub mod candidates;
pub mod commands;
pub mod eval;
pub mod faces;
pub mod fixes;
pub mod intent;
pub mod motion;
pub mod replay;
pub mod resolve;
pub mod sync;
mod tessellate;
#[cfg(test)]
mod tests;
pub mod world;

use super::ir::{Arg, Claim, ModelRef, PartRef};

/// Primitives evaluated here, never by the Python worker.
pub const PRIMITIVES: [&str; 2] = ["placed_overlap", "placed_clearance"];

pub fn is_placed_primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

/// The two sides of a placed-capable rule, as argument names.
pub fn side_args(rule: &str) -> Option<[&'static str; 2]> {
    match rule {
        "no_overlap" => Some(["a", "b"]),
        "clear_of" => Some(["a", "envelope"]),
        "moves_freely" => Some(["moving", "against"]),
        _ => None,
    }
}

/// A model file placed as a mesh (builder `$file`): an `.stl`, or a STEP
/// file through its tessellation.
pub fn is_mesh_model(model: &ModelRef) -> bool {
    model.builder == "$file"
        && (model.entry.to_ascii_lowercase().ends_with(".stl")
            || crate::placements::is_step_path(&model.entry))
}

/// The part references of both sides of a placed-capable rule, when each
/// side is exactly one part.
pub fn sides_of(claim: &Claim) -> Option<[&PartRef; 2]> {
    let names = side_args(&claim.rule)?;
    let part = |n: &str| match claim.args.get(n) {
        Some(Arg::Part(p)) => Some(p),
        _ => None,
    };
    Some([part(names[0])?, part(names[1])?])
}

/// A claim between two parts that live in STL files and are not the same
/// placed instance: its meaning needs the files placed together, so it is
/// checked on the meshes, in Rust.
pub fn is_placed_claim(claim: &Claim) -> bool {
    let Some([a, b]) = sides_of(claim) else {
        return false;
    };
    if !is_mesh_model(&a.model) || !is_mesh_model(&b.model) {
        return false;
    }
    a.model != b.model || matches!((&a.instance, &b.instance), (Some(x), Some(y)) if x != y)
}

/// Whether every model the claim names is a mesh file (so the BRep
/// "assembly skeleton" suggestion makes no sense for it).
pub fn all_mesh(models: &std::collections::BTreeSet<ModelRef>) -> bool {
    !models.is_empty() && models.iter().all(is_mesh_model)
}
