//! What a replay of a placed claim shows: both placed meshes at the worst
//! position of their free motion, and where they meet or come closest.
use super::eval::{Check, Side, worst_of};
use super::world::PlacementWorld;
use crate::mates::measure::min_clearance;
use crate::mates::types::Pose;
use crate::requirements::plan::ClaimPlan;
use base64::Engine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PlacedReplay {
    /// `overlap` or `clearance`.
    pub check: String,
    /// Deepest overlap, or smallest clearance (mm), at `position`.
    pub value_mm: f64,
    /// Where on the free motion the worst value was found.
    pub position: String,
    /// How many positions were measured.
    pub positions: usize,
    /// Side `a`, then side `b` of the claim.
    pub sides: Vec<PlacedSide>,
    /// Closest points of `a` and `b` in world space; the same point where
    /// the parts touch or overlap.
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PlacedSide {
    pub instance: String,
    pub path: String,
    /// World pose at the worst position.
    pub pose: Pose,
    /// Part-local vertices: base64 little-endian `f32` triples.
    pub positions: String,
    /// Triangles: base64 little-endian `u32` triples.
    pub indices: String,
}

fn encode(side: &Side, pose: Pose) -> PlacedSide {
    let mut positions = Vec::with_capacity(side.mesh.vertices.len() * 12);
    for v in &side.mesh.vertices {
        for c in v.to_array() {
            positions.extend_from_slice(&(c as f32).to_le_bytes());
        }
    }
    let mut indices = Vec::with_capacity(side.mesh.triangles.len() * 12);
    for t in &side.mesh.triangles {
        for i in t {
            indices.extend_from_slice(&i.to_le_bytes());
        }
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    PlacedSide {
        instance: side.placement.instance.clone(),
        path: side.placement.part.last_path.clone(),
        pose,
        positions: b64.encode(positions),
        indices: b64.encode(indices),
    }
}

/// Measure the claim again on the current placements and pose both sides
/// at its worst position.
pub fn placed_replay(world: &PlacementWorld, claim: &ClaimPlan) -> Result<PlacedReplay, String> {
    let worst = worst_of(world, claim)?;
    let at = &worst.measured.at;
    let [a, b] = &worst.sides;
    let closest = min_clearance(&a.prepared, &at.pose, &b.prepared, &at.other)
        .map_err(|e| e.to_string())?;
    Ok(PlacedReplay {
        check: match worst.check {
            Check::Overlap => "overlap",
            Check::Clearance => "clearance",
        }
        .to_string(),
        value_mm: worst.measured.value,
        position: at.label(),
        positions: worst.measured.positions,
        sides: vec![encode(a, at.pose), encode(b, at.other)],
        point_a: closest.point_a,
        point_b: closest.point_b,
    })
}
