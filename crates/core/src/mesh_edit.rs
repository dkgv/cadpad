//! Local edits on imported triangle meshes.
//!
//! `continue_plane` clips a half-space. `continue_cylinder` carries a neighboring
//! round through one flat patch. `round_corner` replaces an edge strip with a
//! round tangent to the faces on either side. `drop_to_plane` lowers a connected
//! step onto a reference plane. Shapes those operations cannot change without cutting the
//! rest of the mesh return [`MeshEditError::UnsupportedEdit`].

use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// Direction in which a bounded reference plane edit changes material.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaneEditDirection {
    Add,
    Remove,
}

/// One local mesh edit. Points are in the mesh's own millimetre coordinates.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MeshEditOperation {
    /// Subtract the positive half-space of a plane. The boundary polygon must
    /// contain every removed vertex, so this cannot round a face or drop a pad
    /// that sits inside the rest of the part.
    ContinuePlane {
        plane_point: [f64; 3],
        plane_normal: [f64; 3],
        #[schemars(length(min = 3, max = 256))]
        boundary: Vec<[f64; 3]>,
        direction: PlaneEditDirection,
    },
    /// Replace one flat patch with the neighboring cylinder. The flat must meet
    /// that cylinder along a single edge. `region_normal` is the flat's normal.
    ContinueCylinder {
        axis_point: [f64; 3],
        axis_direction: [f64; 3],
        radius_mm: f64,
        region_point: [f64; 3],
        region_normal: [f64; 3],
    },
    /// Replace a narrow strip between two faces (a flat ledge, chamfer or
    /// partial round) with a round of `radius_mm` tangent to both faces.
    /// `region_point` is on the strip's flat and `region_normal` is its normal.
    /// Without `radius_mm` the radius is measured from the round already beside
    /// the flat.
    RoundCorner {
        region_point: [f64; 3],
        region_normal: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius_mm: Option<f64>,
    },
    /// Project a connected step down onto a plane. `plane_normal` points toward
    /// the raised side. A step of any height is taken when the faces connect it to
    /// the plane and the result stays valid; otherwise the edit is rejected with
    /// the measured reason.
    DropToPlane {
        plane_point: [f64; 3],
        plane_normal: [f64; 3],
        region_point: [f64; 3],
    },
    /// Remove faces folded over themselves: coplanar triangles that face
    /// opposite ways and overlap. Each plane is laid out again over its net
    /// coverage; no vertex leaves its plane. Every other edit runs this first
    /// when the mesh has such faces, and records it ahead of that edit.
    RepairFolds {},
    /// Move the mesh edge from `edge_start` to `edge_end` (and every vertex on
    /// its collinear chain of crease or open edges) onto `target`. The faces
    /// around it stretch and tilt to follow. The edit is rejected when it
    /// would flip, fold or cross triangles, or leave the mesh open.
    MoveEdge {
        edge_start: [f64; 3],
        edge_end: [f64; 3],
        target: EdgeTarget,
        /// Constrain the move to this direction (need not be unit length).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direction: Option<[f64; 3]>,
    },
    /// Bring the far end of one face (the face's boundary toward the target,
    /// plus the smooth faces that continue it and any small flat ledge at its
    /// level) onto the level of a reference. The end moves up or down to the
    /// reference plane: raising adds material, lowering removes it. Faces beside
    /// the end keep their planes where they can, so end vertices slide along
    /// them. `face_point` and `face_normal` pick the face.
    LevelEnd {
        face_point: [f64; 3],
        face_normal: [f64; 3],
        target: LevelTarget,
    },
    /// Close a step: the small face through `face_point` with `face_normal`
    /// where two surfaces that run through it fail to line up. One side's
    /// outline (and every row of its surface along the sweep) moves onto the
    /// other side's profile and the face collapses to zero area. `keep_point`
    /// is a point on the side that stays unchanged; without it the side that
    /// runs the shorter distance conforms, and comparable sides are refused.
    RemoveStep {
        face_point: [f64; 3],
        face_normal: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_point: Option<[f64; 3]>,
    },
    /// Carry the face through `face_point` with `face_normal` out to `stop`
    /// (a face or an edge), replacing the round, chamfer or ledge in between
    /// with a sharp corner against the wall beyond. `level_with` first brings
    /// the face onto another face's or edge's level.
    ExtendFace {
        face_point: [f64; 3],
        face_normal: [f64; 3],
        stop: LevelTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level_with: Option<LevelTarget>,
    },
}

/// What a face's end is levelled with.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(tag = "to", rename_all = "snake_case", deny_unknown_fields)]
pub enum LevelTarget {
    /// A reference face: its own plane when the end can reach it, else the
    /// plane through the face's extreme boundary along the direction of the move.
    Face { point: [f64; 3], normal: [f64; 3] },
    /// Level with an edge: through it, along the plane of a face that meets it.
    Edge { start: [f64; 3], end: [f64; 3] },
}

/// Where a moved edge should end up.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(tag = "to", rename_all = "snake_case", deny_unknown_fields)]
pub enum EdgeTarget {
    /// Onto the line through another edge.
    Edge { start: [f64; 3], end: [f64; 3] },
    /// Onto a plane.
    Plane { point: [f64; 3], normal: [f64; 3] },
    /// Through a point.
    Point { point: [f64; 3] },
    /// By a translation in millimetres.
    Offset { offset_mm: [f64; 3] },
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum MeshEditError {
    /// An edit the mesh cannot take, with the measured reason.
    #[error("{0}")]
    Rejected(String),
    /// The request does not say which of several readings is meant; the
    /// message names them so the caller can pick again.
    #[error("{0}")]
    Ambiguous(String),
    #[error("plane point and normal must contain only finite coordinates")]
    NonFinitePlane,
    #[error("plane normal must have non-zero length")]
    ZeroNormal,
    #[error("edit boundary must contain three to 256 finite points")]
    InvalidBoundary,
    #[error("edit boundary points must lie on the reference plane")]
    BoundaryOffPlane,
    #[error("only subtractive plane continuation is currently supported")]
    UnsupportedDirection,
    #[error("{0}")]
    UnsupportedEdit(&'static str),
    #[error("cylinder radius must be positive")]
    InvalidRadius,
    #[error("mesh is not a closed orientable two-manifold")]
    InvalidTopology,
    /// The operation needs a closed solid and the mesh is an open surface.
    #[error("this edit needs a closed solid: the mesh has {boundary_edges} open boundary edges")]
    RequiresClosed { boundary_edges: usize },
    #[error("plane cut must produce exactly one simple cross-section loop")]
    UnsupportedCrossSection,
    #[error("the boundary polygon does not contain every removed vertex projection")]
    OutsideBoundary,
    #[error("the edit would collapse a triangle")]
    CollapsedFacet,
    #[error("boundary polygon must be convex and non-degenerate")]
    InvalidPolygon,
    #[error("mesh coordinates and topology are invalid")]
    InvalidMesh,
}

/// Validate fields that do not depend on the mesh. Cylinder and pad checks that
/// need the triangles happen in [`apply_edit_described`] and return [`MeshEditError::UnsupportedEdit`].
pub fn validate_operation(operation: &MeshEditOperation) -> Result<(), MeshEditError> {
    match operation {
        MeshEditOperation::ContinuePlane { .. } => validate_planar_edit(operation),
        MeshEditOperation::ContinueCylinder {
            axis_point,
            axis_direction,
            radius_mm,
            region_point,
            region_normal,
        } => {
            finite_coords(
                axis_point
                    .iter()
                    .chain(axis_direction)
                    .chain(region_point)
                    .chain(region_normal),
            )?;
            if axis_direction.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON
                || region_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON
            {
                return Err(MeshEditError::ZeroNormal);
            }
            if !radius_mm.is_finite() || *radius_mm <= 0.0 {
                return Err(MeshEditError::InvalidRadius);
            }
            Ok(())
        }
        MeshEditOperation::RoundCorner {
            region_point,
            region_normal,
            radius_mm,
        } => {
            finite_coords(region_point.iter().chain(region_normal))?;
            if region_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                return Err(MeshEditError::ZeroNormal);
            }
            if radius_mm.is_some_and(|radius| !radius.is_finite() || radius <= 0.0) {
                return Err(MeshEditError::InvalidRadius);
            }
            Ok(())
        }
        MeshEditOperation::DropToPlane {
            plane_point,
            plane_normal,
            region_point,
        } => {
            finite_coords(plane_point.iter().chain(plane_normal).chain(region_point))?;
            if plane_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                return Err(MeshEditError::ZeroNormal);
            }
            Ok(())
        }
        MeshEditOperation::RepairFolds {} => Ok(()),
        MeshEditOperation::MoveEdge {
            edge_start,
            edge_end,
            target,
            direction,
        } => crate::mesh_move_edge::validate(*edge_start, *edge_end, target, *direction),
        MeshEditOperation::LevelEnd {
            face_point,
            face_normal,
            target,
        } => {
            finite_coords(face_point.iter().chain(face_normal))?;
            match target {
                LevelTarget::Face { point, normal } => {
                    finite_coords(point.iter().chain(normal))?;
                    if normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                        return Err(MeshEditError::ZeroNormal);
                    }
                }
                LevelTarget::Edge { start, end } => {
                    finite_coords(start.iter().chain(end))?;
                    if DVec3::from_array(*start).distance(DVec3::from_array(*end)) <= 1e-9 {
                        return Err(MeshEditError::Rejected(
                            "the reference edge has no length".into(),
                        ));
                    }
                }
            }
            if face_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                return Err(MeshEditError::ZeroNormal);
            }
            Ok(())
        }
        MeshEditOperation::RemoveStep {
            face_point,
            face_normal,
            keep_point,
        } => {
            finite_coords(
                face_point
                    .iter()
                    .chain(face_normal)
                    .chain(keep_point.iter().flatten()),
            )?;
            if face_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                return Err(MeshEditError::ZeroNormal);
            }
            Ok(())
        }
        MeshEditOperation::ExtendFace {
            face_point,
            face_normal,
            stop,
            level_with,
        } => {
            finite_coords(face_point.iter().chain(face_normal))?;
            if face_normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                return Err(MeshEditError::ZeroNormal);
            }
            for target in std::iter::once(stop).chain(level_with.iter()) {
                match target {
                    LevelTarget::Face { point, normal } => {
                        finite_coords(point.iter().chain(normal))?;
                        if normal.iter().map(|v| v * v).sum::<f64>() <= f64::EPSILON {
                            return Err(MeshEditError::ZeroNormal);
                        }
                    }
                    LevelTarget::Edge { start, end } => {
                        finite_coords(start.iter().chain(end))?;
                        if DVec3::from_array(*start).distance(DVec3::from_array(*end)) <= 1e-9 {
                            return Err(MeshEditError::Rejected("the edge has no length".into()));
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

fn finite_coords<'a>(mut values: impl Iterator<Item = &'a f64>) -> Result<(), MeshEditError> {
    if values.any(|value| !value.is_finite()) {
        Err(MeshEditError::NonFinitePlane)
    } else {
        Ok(())
    }
}

/// Which topology a mesh has, and how many open boundary edges it carries.
///
/// Edges shared by three or more facets are not counted as open: they are a
/// non-manifold connection, which [`crate::mesh_surface::ensure_closed`] reports
/// on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    /// Every edge is shared by exactly two facets.
    Closed,
    /// The surface is missing facets along `boundary_edges` edges.
    Open { boundary_edges: usize },
}

/// Whether an operation needs a closed solid (plan I03).
///
/// Only the rigid `transform_mesh` step runs on an open surface: it moves every
/// vertex by the same matrix and cannot change which edges are open. Every
/// operation in [`MeshEditOperation`] picks a region and re-skins it, so it
/// needs a closed solid, and a request on an open surface is refused with
/// [`MeshEditError::RequiresClosed`], whose message carries the boundary edge
/// count.
pub fn requires_closed_solid(operation: &MeshEditOperation) -> bool {
    match operation {
        MeshEditOperation::ContinuePlane { .. }
        | MeshEditOperation::ContinueCylinder { .. }
        | MeshEditOperation::RoundCorner { .. }
        | MeshEditOperation::DropToPlane { .. }
        | MeshEditOperation::RepairFolds {}
        | MeshEditOperation::MoveEdge { .. }
        | MeshEditOperation::LevelEnd { .. }
        | MeshEditOperation::RemoveStep { .. }
        | MeshEditOperation::ExtendFace { .. } => true,
    }
}

/// Classify a mesh by the edges used by exactly one facet.
pub fn surface_kind(mesh: &crate::mates::types::Mesh) -> SurfaceKind {
    let mut uses: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for triangle in &mesh.triangles {
        for (start, end) in [(0, 1), (1, 2), (2, 0)] {
            let (a, b) = (triangle[start], triangle[end]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let boundary_edges = uses.values().filter(|count| **count == 1).count();
    if boundary_edges == 0 {
        SurfaceKind::Closed
    } else {
        SurfaceKind::Open { boundary_edges }
    }
}

/// Apply one operation. Plane cuts keep their boundary rule. A round or a step
/// the kernel cannot separate from the rest of the mesh is [`MeshEditError::UnsupportedEdit`].
/// The edit's result, plus a plain-words reading of what it measured on this
/// mesh (how far and which way an end moved) when the edit has one.
pub fn apply_edit_described(
    mesh: &crate::mates::types::Mesh,
    operation: &MeshEditOperation,
) -> Result<(crate::mates::types::Mesh, Option<String>), MeshEditError> {
    validate_operation(operation)?;
    if requires_closed_solid(operation)
        && let SurfaceKind::Open { boundary_edges } = surface_kind(mesh)
    {
        return Err(MeshEditError::RequiresClosed { boundary_edges });
    }
    if let MeshEditOperation::LevelEnd {
        face_point,
        face_normal,
        target,
    } = operation
    {
        return crate::mesh_flush::level_end(mesh, *face_point, *face_normal, target)
            .map(|(mesh, reading)| (mesh, Some(reading)));
    }
    if let MeshEditOperation::RemoveStep {
        face_point,
        face_normal,
        keep_point,
    } = operation
    {
        return crate::mesh_step::remove_step(mesh, *face_point, *face_normal, *keep_point)
            .map(|(mesh, reading)| (mesh, Some(reading)));
    }
    if let MeshEditOperation::ExtendFace {
        face_point,
        face_normal,
        stop,
        level_with,
    } = operation
    {
        return crate::mesh_extend::extend_face(
            mesh,
            *face_point,
            *face_normal,
            stop,
            level_with.as_ref(),
        )
        .map(|(mesh, reading)| (mesh, Some(reading)));
    }
    apply_edit_plain(mesh, operation).map(|mesh| (mesh, None))
}

fn apply_edit_plain(
    mesh: &crate::mates::types::Mesh,
    operation: &MeshEditOperation,
) -> Result<crate::mates::types::Mesh, MeshEditError> {
    match operation {
        MeshEditOperation::ContinuePlane { .. } => apply_planar_edit(mesh, operation),
        MeshEditOperation::ContinueCylinder {
            axis_point,
            axis_direction,
            radius_mm,
            region_point,
            region_normal,
        } => crate::mesh_surface::continue_cylinder(
            mesh,
            *axis_point,
            *axis_direction,
            *radius_mm,
            *region_point,
            *region_normal,
        ),
        MeshEditOperation::RoundCorner {
            region_point,
            region_normal,
            radius_mm,
        } => crate::mesh_surface::round_corner(mesh, *region_point, *region_normal, *radius_mm),
        MeshEditOperation::DropToPlane {
            plane_point,
            plane_normal,
            region_point,
        } => crate::mesh_surface::drop_to_plane(mesh, *plane_point, *plane_normal, *region_point),
        MeshEditOperation::RepairFolds {} => match crate::mesh_surface::repair_folds(mesh)? {
            (_, 0) => Err(MeshEditError::UnsupportedEdit(NO_FOLDS)),
            (repaired, _) => Ok(repaired),
        },
        MeshEditOperation::MoveEdge {
            edge_start,
            edge_end,
            target,
            direction,
        } => crate::mesh_move_edge::move_edge(mesh, *edge_start, *edge_end, target, *direction),
        MeshEditOperation::LevelEnd { .. }
        | MeshEditOperation::RemoveStep { .. }
        | MeshEditOperation::ExtendFace { .. } => {
            unreachable!(
                "level_end, remove_step and extend_face are applied by apply_edit_described"
            )
        }
    }
}

/// The reply when a repair has nothing to remove.
pub const NO_FOLDS: &str = "the mesh has no folded faces";

/// Validate a plane cut's frame and boundary without modifying a mesh.
pub fn validate_planar_edit(operation: &MeshEditOperation) -> Result<(), MeshEditError> {
    let MeshEditOperation::ContinuePlane {
        plane_point,
        plane_normal,
        boundary,
        ..
    } = operation
    else {
        return Ok(());
    };
    if plane_point
        .iter()
        .chain(plane_normal)
        .any(|v| !v.is_finite())
    {
        return Err(MeshEditError::NonFinitePlane);
    }
    let norm = plane_normal.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !norm.is_finite() || norm <= f64::EPSILON {
        return Err(MeshEditError::ZeroNormal);
    }
    if !(3..=256).contains(&boundary.len()) || boundary.iter().flatten().any(|v| !v.is_finite()) {
        return Err(MeshEditError::InvalidBoundary);
    }
    // Scale-aware tolerance avoids rejecting coordinates rounded through STL
    // f32 while still catching a boundary that does not describe this plane.
    let point_scale = plane_point.iter().fold(1.0_f64, |s, x| s.max(x.abs()));
    let tolerance = 1.0e-6 * point_scale;
    if boundary.iter().any(|p| {
        let distance = (0..3)
            .map(|i| (p[i] - plane_point[i]) * plane_normal[i])
            .sum::<f64>()
            .abs()
            / norm;
        distance > tolerance
    }) {
        return Err(MeshEditError::BoundaryOffPlane);
    }
    Ok(())
}

fn vec3(v: [f64; 3]) -> DVec3 {
    DVec3::from_array(v)
}

fn point_in_convex_polygon(
    p: DVec3,
    poly: &[DVec3],
    origin: DVec3,
    u: DVec3,
    v: DVec3,
    eps: f64,
) -> bool {
    let q = DVec3::new((p - origin).dot(u), (p - origin).dot(v), 0.0);
    let points: Vec<_> = poly
        .iter()
        .map(|x| {
            let d = *x - origin;
            DVec3::new(d.dot(u), d.dot(v), 0.0)
        })
        .collect();
    let mut sign = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let cross = (b.x - a.x) * (q.y - a.y) - (b.y - a.y) * (q.x - a.x);
        if cross.abs() <= eps {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// Clip the positive half-space of one plane from a closed mesh and cap the
/// resulting single cross-section. The boundary polygon must contain the
/// projection of every removed vertex; this conservative rule ensures the
/// infinite plane cut cannot affect unrelated portions of the mesh.
pub fn apply_planar_edit(
    mesh: &crate::mates::types::Mesh,
    operation: &MeshEditOperation,
) -> Result<crate::mates::types::Mesh, MeshEditError> {
    validate_planar_edit(operation)?;
    use crate::mates::types::Mesh;
    let MeshEditOperation::ContinuePlane {
        plane_point,
        plane_normal,
        boundary,
        direction,
    } = operation
    else {
        return Err(MeshEditError::UnsupportedEdit(
            "this edit is not a plane cut",
        ));
    };
    if *direction != PlaneEditDirection::Remove {
        return Err(MeshEditError::UnsupportedDirection);
    }
    if mesh.vertices.is_empty()
        || mesh.triangles.is_empty()
        || mesh.vertices.iter().any(|p| !p.is_finite())
        || mesh
            .triangles
            .iter()
            .flatten()
            .any(|&i| i as usize >= mesh.vertices.len())
    {
        return Err(MeshEditError::InvalidMesh);
    }
    let p0 = vec3(*plane_point);
    let n = vec3(*plane_normal).normalize();
    let scale = mesh
        .vertices
        .iter()
        .fold(1.0_f64, |s, p| s.max(p.abs().max_element()));
    let eps = scale * 1.0e-9;
    let dist: Vec<f64> = mesh.vertices.iter().map(|p| (*p - p0).dot(n)).collect();
    let mut edges: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    let mut directed_edges: BTreeMap<(u32, u32), i32> = BTreeMap::new();
    let mut volume6 = 0.0;
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
        volume6 += a.dot(b.cross(c));
        for e in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *edges.entry((e.0.min(e.1), e.0.max(e.1))).or_default() += 1;
            *directed_edges
                .entry((e.0.min(e.1), e.0.max(e.1)))
                .or_default() += if e.0 < e.1 { 1 } else { -1 };
        }
    }
    if edges.values().any(|&count| count != 2)
        || directed_edges.values().any(|&orientation| orientation != 0)
        || volume6.abs() <= eps.powi(3)
    {
        return Err(MeshEditError::InvalidTopology);
    }
    if !dist.iter().any(|d| *d > eps) || !dist.iter().any(|d| *d < -eps) {
        return Err(MeshEditError::UnsupportedCrossSection);
    }
    let mut u = n.cross(DVec3::X);
    if u.length_squared() < 1e-12 {
        u = n.cross(DVec3::Y);
    }
    u = u.normalize();
    let v = n.cross(u).normalize();
    let poly: Vec<DVec3> = boundary.iter().map(|p| vec3(*p)).collect();
    // Convexity check also prevents ambiguous containment semantics.
    let mut turn = 0.0_f64;
    for i in 0..poly.len() {
        if (poly[(i + 1) % poly.len()] - poly[i]).length() <= eps {
            return Err(MeshEditError::InvalidPolygon);
        }
        let a = poly[i] - p0;
        let b = poly[(i + 1) % poly.len()] - p0;
        let c = poly[(i + 2) % poly.len()] - p0;
        let z = ((b - a).dot(u)) * ((c - b).dot(v)) - ((b - a).dot(v)) * ((c - b).dot(u));
        if z.abs() > eps {
            if turn == 0.0 {
                turn = z.signum()
            } else if z.signum() != turn {
                return Err(MeshEditError::InvalidPolygon);
            }
        }
    }
    if turn == 0.0 {
        return Err(MeshEditError::InvalidPolygon);
    }
    for (i, p) in mesh.vertices.iter().enumerate() {
        if dist[i] > eps && !point_in_convex_polygon(*p, &poly, p0, u, v, eps) {
            return Err(MeshEditError::OutsideBoundary);
        }
    }

    let mut out = Mesh {
        vertices: mesh.vertices.clone(),
        triangles: Vec::new(),
    };
    let mut intersections: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut cut_segments = Vec::<(u32, u32)>::new();
    let mut cut_vertex = |a: u32, b: u32, vertices: &mut Vec<DVec3>| -> u32 {
        let key = (a.min(b), a.max(b));
        *intersections.entry(key).or_insert_with(|| {
            if dist[a as usize].abs() <= eps {
                return a;
            }
            if dist[b as usize].abs() <= eps {
                return b;
            }
            let t = dist[a as usize] / (dist[a as usize] - dist[b as usize]);
            vertices.push(mesh.vertices[a as usize].lerp(mesh.vertices[b as usize], t));
            (vertices.len() - 1) as u32
        })
    };
    for tri in &mesh.triangles {
        if tri.iter().all(|id| dist[*id as usize].abs() <= eps) {
            // A whole input facet coincident with the cut plane makes it
            // ambiguous whether that facet is retained surface or replaced
            // cap. Do not duplicate it or silently change its role.
            return Err(MeshEditError::UnsupportedCrossSection);
        }
        let mut clipped = Vec::<u32>::new();
        let mut crossed = Vec::new();
        for i in 0..3 {
            let a = tri[i];
            let b = tri[(i + 1) % 3];
            let da = dist[a as usize];
            let db = dist[b as usize];
            let ina = da <= eps;
            let inb = db <= eps;
            if ina {
                clipped.push(a);
            }
            if ina != inb {
                let x = cut_vertex(a, b, &mut out.vertices);
                clipped.push(x);
                crossed.push(x);
            }
        }
        clipped.dedup();
        if clipped.len() > 1 && clipped.first() == clipped.last() {
            clipped.pop();
        }
        for i in 1..clipped.len().saturating_sub(1) {
            if (out.vertices[clipped[i as usize] as usize] - out.vertices[clipped[0] as usize])
                .cross(out.vertices[clipped[i + 1] as usize] - out.vertices[clipped[0] as usize])
                .length_squared()
                <= eps.powi(4)
            {
                return Err(MeshEditError::CollapsedFacet);
            }
            out.triangles.push([clipped[0], clipped[i], clipped[i + 1]]);
        }
        crossed.sort_unstable();
        crossed.dedup();
        if crossed.len() == 2 {
            cut_segments.push((crossed[0], crossed[1]));
        }
    }
    drop(cut_vertex);
    // Build one deterministic loop from the per-triangle cut segments.
    let mut adjacency: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (a, b) in cut_segments {
        adjacency.entry(a).or_default().push(b);
        adjacency.entry(b).or_default().push(a);
    }
    if adjacency.len() < 3 || adjacency.values().any(|xs| xs.len() != 2) {
        return Err(MeshEditError::UnsupportedCrossSection);
    }
    let start = *adjacency.keys().next().unwrap();
    let mut loop_ids = vec![start];
    let mut prev = u32::MAX;
    let mut cur = start;
    loop {
        let xs = &adjacency[&cur];
        let next = if xs[0] != prev { xs[0] } else { xs[1] };
        if next == start {
            break;
        }
        if loop_ids.len() >= adjacency.len() {
            return Err(MeshEditError::UnsupportedCrossSection);
        }
        loop_ids.push(next);
        prev = cur;
        cur = next;
    }
    if loop_ids.len() != adjacency.len() {
        return Err(MeshEditError::UnsupportedCrossSection);
    }
    let center = loop_ids
        .iter()
        .map(|i| out.vertices[*i as usize])
        .sum::<DVec3>()
        / (loop_ids.len() as f64);
    loop_ids.sort_by(|a, b| {
        let pa = out.vertices[*a as usize] - center;
        let pb = out.vertices[*b as usize] - center;
        pa.dot(v)
            .atan2(pa.dot(u))
            .total_cmp(&pb.dot(v).atan2(pb.dot(u)))
    });
    let area = loop_ids
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let p = out.vertices[*a as usize] - p0;
            let q = out.vertices[loop_ids[(i + 1) % loop_ids.len()] as usize] - p0;
            p.dot(u) * q.dot(v) - q.dot(u) * p.dot(v)
        })
        .sum::<f64>();
    let mut cross_sign = 0.0;
    for i in 0..loop_ids.len() {
        let a = out.vertices[loop_ids[i] as usize];
        let b = out.vertices[loop_ids[(i + 1) % loop_ids.len()] as usize];
        let c = out.vertices[loop_ids[(i + 2) % loop_ids.len()] as usize];
        let ab = b - a;
        let bc = c - b;
        let turn = ab.dot(u) * bc.dot(v) - ab.dot(v) * bc.dot(u);
        if turn.abs() > eps * eps {
            if cross_sign == 0.0 {
                cross_sign = turn.signum();
            } else if turn.signum() != cross_sign {
                return Err(MeshEditError::UnsupportedCrossSection);
            }
        }
    }
    if cross_sign == 0.0 {
        return Err(MeshEditError::UnsupportedCrossSection);
    }
    if (area < 0.0) != (volume6 < 0.0) {
        loop_ids.reverse();
    }
    // A fan from a boundary vertex makes zero-area triangles when the cut
    // contour contains collinear points (common where STL facet diagonals
    // cross the plane). A centroid fan retains every boundary edge while
    // keeping each cap triangle non-degenerate for a convex contour.
    let cap_center = loop_ids
        .iter()
        .map(|i| out.vertices[*i as usize])
        .sum::<DVec3>()
        / loop_ids.len() as f64;
    let center_id = out.vertices.len() as u32;
    out.vertices.push(cap_center);
    for i in 0..loop_ids.len() {
        let tri = [center_id, loop_ids[i], loop_ids[(i + 1) % loop_ids.len()]];
        let [a, b, c] = tri.map(|id| out.vertices[id as usize]);
        if (b - a).cross(c - a).length_squared() <= eps.powi(4) {
            return Err(MeshEditError::CollapsedFacet);
        }
        out.triangles.push(tri);
    }
    let mut remap = vec![u32::MAX; out.vertices.len()];
    let mut compact = Vec::new();
    for tri in &mut out.triangles {
        for id in tri {
            let old = *id as usize;
            if remap[old] == u32::MAX {
                remap[old] = compact.len() as u32;
                compact.push(out.vertices[old]);
            }
            *id = remap[old];
        }
    }
    out.vertices = compact;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> MeshEditOperation {
        MeshEditOperation::ContinuePlane {
            plane_point: [0.0, 0.0, 2.0],
            plane_normal: [0.0, 0.0, 1.0],
            boundary: vec![[-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [1.0, 1.0, 2.0]],
            direction: PlaneEditDirection::Add,
        }
    }

    #[test]
    fn accepts_finite_coplanar_boundary() {
        assert_eq!(validate_planar_edit(&request()), Ok(()));
    }

    #[test]
    fn open_surfaces_refuse_every_local_edit_and_closed_solids_accept_them() {
        let open = crate::mates::types::Mesh {
            vertices: vec![DVec3::ZERO, DVec3::X, DVec3::Y],
            triangles: vec![[0, 1, 2]],
        };
        assert_eq!(
            surface_kind(&open),
            SurfaceKind::Open { boundary_edges: 3 }
        );
        assert_eq!(surface_kind(&box_mesh()), SurfaceKind::Closed);

        let point = [0.0; 3];
        let operations = [
            request(),
            MeshEditOperation::ContinueCylinder {
                axis_point: point,
                axis_direction: [0.0, 0.0, 1.0],
                radius_mm: 1.0,
                region_point: point,
                region_normal: [0.0, 0.0, 1.0],
            },
            MeshEditOperation::RoundCorner {
                region_point: point,
                region_normal: [0.0, 0.0, 1.0],
                radius_mm: Some(1.0),
            },
            MeshEditOperation::DropToPlane {
                plane_point: point,
                plane_normal: [0.0, 0.0, 1.0],
                region_point: point,
            },
            MeshEditOperation::RepairFolds {},
            MeshEditOperation::MoveEdge {
                edge_start: point,
                edge_end: [0.0, 1.0, 0.0],
                target: EdgeTarget::Point { point },
                direction: None,
            },
            MeshEditOperation::LevelEnd {
                face_point: point,
                face_normal: [0.0, 0.0, 1.0],
                target: LevelTarget::Face {
                    point,
                    normal: [0.0, 0.0, 1.0],
                },
            },
            MeshEditOperation::RemoveStep {
                face_point: point,
                face_normal: [0.0, 0.0, 1.0],
                keep_point: None,
            },
            MeshEditOperation::ExtendFace {
                face_point: point,
                face_normal: [0.0, 0.0, 1.0],
                stop: LevelTarget::Edge {
                    start: point,
                    end: [0.0, 1.0, 0.0],
                },
                level_with: None,
            },
        ];
        for operation in &operations {
            assert!(requires_closed_solid(operation), "{operation:?}");
            assert!(
                matches!(
                    apply_edit_described(&open, operation),
                    Err(MeshEditError::RequiresClosed { boundary_edges: 3 })
                ),
                "{operation:?}"
            );
        }
    }

    #[test]
    fn rejects_zero_normal_and_off_plane_boundary() {
        let mut op = request();
        if let MeshEditOperation::ContinuePlane { plane_normal, .. } = &mut op {
            *plane_normal = [0.0; 3];
        }
        assert_eq!(validate_planar_edit(&op), Err(MeshEditError::ZeroNormal));

        let mut op = request();
        if let MeshEditOperation::ContinuePlane { boundary, .. } = &mut op {
            boundary[0][2] = 2.1;
        }
        assert_eq!(
            validate_planar_edit(&op),
            Err(MeshEditError::BoundaryOffPlane)
        );
    }

    #[test]
    fn subtractive_cut_caps_a_box_and_preserves_closedness() {
        use crate::mates::types::Mesh;
        let vertices = vec![
            DVec3::new(-1., -1., -1.),
            DVec3::new(1., -1., -1.),
            DVec3::new(1., 1., -1.),
            DVec3::new(-1., 1., -1.),
            DVec3::new(-1., -1., 1.),
            DVec3::new(1., -1., 1.),
            DVec3::new(1., 1., 1.),
            DVec3::new(-1., 1., 1.),
        ];
        let triangles = vec![
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let mesh = Mesh {
            vertices,
            triangles,
        };
        let op = MeshEditOperation::ContinuePlane {
            plane_point: [0., 0., 0.],
            plane_normal: [0., 0., 1.],
            boundary: vec![[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
            direction: PlaneEditDirection::Remove,
        };
        let clipped = apply_planar_edit(&mesh, &op).unwrap();
        assert!(clipped.triangles.len() >= 12);
        let mut counts = BTreeMap::new();
        for t in &clipped.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *counts.entry((a.min(b), a.max(b))).or_insert(0usize) += 1;
            }
        }
        assert!(counts.values().all(|n| *n == 2));
        assert!(clipped.vertices.iter().all(|p| p.z <= 1.0 + 1e-9));
    }

    #[test]
    fn reversed_input_winding_keeps_cap_orientation_consistent() {
        let mut mesh = box_mesh();
        for tri in &mut mesh.triangles {
            tri.swap(1, 2);
        }
        let clipped = apply_planar_edit(&mesh, &cut_op()).unwrap();
        assert_oriented_closed(&clipped);
        let signed_volume6: f64 = clipped
            .triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| clipped.vertices[i as usize]);
                a.dot(b.cross(c))
            })
            .sum();
        assert!(
            signed_volume6 < 0.0,
            "global reversed winding should be preserved"
        );
    }

    #[test]
    fn cut_through_existing_vertex_reuses_it_and_stays_manifold() {
        use crate::mates::types::Mesh;
        // A tetrahedron with a vertex exactly on the cut plane and vertices
        // on both sides. Face winding is oriented consistently by signed volume.
        let vertices = vec![
            DVec3::new(0., 0., 0.),
            DVec3::new(0., 0., 1.),
            DVec3::new(-1., 0., -1.),
            DVec3::new(1., 1., -1.),
        ];
        let mut triangles = vec![[0, 1, 2], [0, 2, 3], [0, 3, 1], [1, 3, 2]];
        let vol: f64 = triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| vertices[i as usize]);
                a.dot(b.cross(c))
            })
            .sum();
        if vol < 0. {
            for t in &mut triangles {
                t.swap(1, 2);
            }
        }
        let mesh = Mesh {
            vertices,
            triangles,
        };
        let op = MeshEditOperation::ContinuePlane {
            plane_point: [0., 0., 0.],
            plane_normal: [0., 0., 1.],
            boundary: vec![[-2., -2., 0.], [2., -2., 0.], [2., 2., 0.], [-2., 2., 0.]],
            direction: PlaneEditDirection::Remove,
        };
        let clipped = apply_planar_edit(&mesh, &op).unwrap();
        assert_oriented_closed(&clipped);
        assert!(clipped.vertices.iter().any(|p| *p == DVec3::ZERO));
    }

    #[test]
    fn rejects_removed_geometry_outside_boundary_and_repeated_polygon_vertices() {
        let mesh = box_mesh();
        let mut op = cut_op();
        if let MeshEditOperation::ContinuePlane { boundary, .. } = &mut op {
            *boundary = vec![
                [-0.5, -0.5, 0.],
                [0.5, -0.5, 0.],
                [0.5, 0.5, 0.],
                [-0.5, 0.5, 0.],
            ];
        }
        assert_eq!(
            apply_planar_edit(&mesh, &op),
            Err(MeshEditError::OutsideBoundary)
        );
        if let MeshEditOperation::ContinuePlane { boundary, .. } = &mut op {
            *boundary = vec![
                [-1., -1., 0.],
                [1., -1., 0.],
                [1., 1., 0.],
                [1., 1., 0.],
                [-1., 1., 0.],
            ];
        }
        assert_eq!(
            apply_planar_edit(&mesh, &op),
            Err(MeshEditError::InvalidPolygon)
        );
    }

    fn box_mesh() -> crate::mates::types::Mesh {
        use crate::mates::types::Mesh;
        Mesh {
            vertices: vec![
                DVec3::new(-1., -1., -1.),
                DVec3::new(1., -1., -1.),
                DVec3::new(1., 1., -1.),
                DVec3::new(-1., 1., -1.),
                DVec3::new(-1., -1., 1.),
                DVec3::new(1., -1., 1.),
                DVec3::new(1., 1., 1.),
                DVec3::new(-1., 1., 1.),
            ],
            triangles: vec![
                [0, 2, 1],
                [0, 3, 2],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [1, 2, 6],
                [1, 6, 5],
                [2, 3, 7],
                [2, 7, 6],
                [3, 0, 4],
                [3, 4, 7],
            ],
        }
    }

    fn cut_op() -> MeshEditOperation {
        MeshEditOperation::ContinuePlane {
            plane_point: [0., 0., 0.],
            plane_normal: [0., 0., 1.],
            boundary: vec![[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
            direction: PlaneEditDirection::Remove,
        }
    }

    fn assert_oriented_closed(mesh: &crate::mates::types::Mesh) {
        let mut directed = BTreeMap::<(u32, u32), i32>::new();
        for t in &mesh.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *directed.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
        assert!(directed.values().all(|count| *count == 0));
    }
}
