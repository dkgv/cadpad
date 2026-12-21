//! Edge-query resolution and chamfer/fillet finishes for the candidate worker.
//!
//! Edge selectors use the persistent face roles published by the base shape,
//! never revision-local edge ordinals from an earlier build. The supported
//! analytic finishes are:
//!
//! - a chamfer of one rim of a box through-hole (conical frustum),
//! - a chamfer of one box edge (planar bevel), and
//! - a concave fillet of an extruded profile corner (cylindrical arc).

use crate::WorkerError;
use crate::fillet;
use crate::geometry::{
    Axis, Bounds, BoxShape, HoledBoxShape, MassProperties, Mat3, Shape, TOL_MM, add, distance, dot,
    scale, sub,
};
use crate::primitives::{
    CURVE_CIRCLE, CURVE_LINE, ConeShape, CylinderShape, EdgeInfo, FaceInfo, HoleSpec,
    SURFACE_CONE, SURFACE_CYLINDER, SURFACE_PLANE, cone_mass_properties,
    cylinder_mass_properties, parallel_axis_shift,
};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::f64::consts::PI;

// ---------------------------------------------------------------------------
// Edge selector resolution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SelectedEdge {
    pub index: usize,
    pub override_value: Option<f64>,
}

impl Shape {
    /// Map each edge ordinal to the distinct face ordinals incident to it.
    pub(crate) fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        match self {
            Self::Box(_) => box_edge_incidence(),
            Self::BoxWithHoles(shape) => {
                let axis = shape.hole.axis_index();
                let mut incidence = box_edge_incidence();
                incidence.push(vec![2 * axis, shape.wall_face()]);
                incidence.push(vec![2 * axis + 1, shape.wall_face()]);
                incidence
            }
            Self::FeatureBox(shape) => shape.edge_face_incidence(),
            Self::Cylinder(_) => vec![vec![0, 2], vec![0, 1]],
            Self::CylinderWithHole(_) => vec![
                vec![0, 2],
                vec![0, 1],
                vec![3, 2],
                vec![3, 1],
            ],
            Self::Sphere(_) => Vec::new(),
            Self::Cone(shape) => {
                let mut incidence = Vec::new();
                for edge in 0..shape.edge_count() {
                    let face = if shape.bottom_edge() == Some(edge) {
                        shape.bottom_face().unwrap_or(0)
                    } else {
                        shape.top_face().unwrap_or(0)
                    };
                    incidence.push(vec![0, face]);
                }
                incidence
            }
            Self::Extrude(shape) => extrude_edge_incidence(shape),
            Self::Sweep(shape) => vec![Vec::new(); shape.edge_count()],
            Self::HelixSweep(shape) => vec![Vec::new(); shape.edge_count()],
            Self::ThreadedCylinder(shape) => vec![Vec::new(); shape.edge_count()],
            Self::Loft(shape) => vec![Vec::new(); shape.edge_count()],
            Self::Revolve(shape) => {
                let mut incidence = Vec::new();
                let mut offset = 0usize;
                for (loop_value, _) in shape.profile.loops() {
                    let count = loop_value.segments.len();
                    if count == 1 && loop_value.segments[0].is_full_circle() {
                        offset += count;
                        continue;
                    }
                    for local in 0..count {
                        let current = offset + local;
                        let previous = offset + (local + count - 1) % count;
                        incidence.push(vec![previous, current]);
                    }
                    offset += count;
                }
                incidence
            }
            Self::ChamferedBox(shape) => shape.extrude.edge_face_incidence_for_extrude(),
            Self::ChamferedHoledBox(shape) => shape.edge_face_incidence(),
            Self::FilletedExtrude(shape) => shape.extrude.edge_face_incidence_for_extrude(),
            Self::Filleted(shape) => shape.edge_face_incidence(),
            Self::ProfiledBox(shape) => shape.extrude.edge_face_incidence_for_extrude(),
            Self::ShellBox(shape) => shape.edge_face_incidence(),
            Self::ShellPrism(shape) => shape.edge_face_incidence(),
            Self::BooleanBox(shape) => vec![Vec::new(); shape.edge_count()],
            Self::BoxSphereIntersection(_) => vec![Vec::new(); 6],
            Self::CylinderIntersection(_) => Vec::new(),
            Self::Compound(shape) => {
                let mut incidence = Vec::new();
                let mut face_offset = 0usize;
                for child in &shape.shapes {
                    for mut faces in child.edge_face_incidence() {
                        for face in &mut faces {
                            *face += face_offset;
                        }
                        incidence.push(faces);
                    }
                    face_offset += child.face_count();
                }
                incidence
            }
            Self::Transformed(shape) => shape.inner.edge_face_incidence(),
            Self::Rotor(shape) => extrude_edge_incidence(&shape.extrude),
            Self::CircularBlades(shape) => extrude_edge_incidence(&shape.seed),
            Self::Imported(shape) => vec![Vec::new(); shape.edge_count()],
            Self::Brep(shape) => shape.edge_face_incidence(),
        }
    }

    pub(crate) fn role_faces(&self) -> BTreeMap<String, Vec<usize>> {
        let mut map = BTreeMap::<String, Vec<usize>>::new();
        for (key, face) in self.feature_roles() {
            let entry = map.entry(key).or_default();
            if !entry.contains(&face) {
                entry.push(face);
            }
        }
        map
    }

    pub(crate) fn edge_matches_keyword(&self, index: usize, keyword: &str) -> bool {
        let bounds = self.bounds();
        let b = self.edge_rotated_bounds(index, Mat3::IDENTITY);
        let size = b.size;
        match keyword {
            "all" => true,
            "vertical" => size[2] > TOL_MM && size[0] < TOL_MM && size[1] < TOL_MM,
            "outer_vertical" => {
                let outer_x = (b.min[0] - bounds.min[0]).abs() < TOL_MM
                    || (b.min[0] - bounds.max[0]).abs() < TOL_MM;
                let outer_y = (b.min[1] - bounds.min[1]).abs() < TOL_MM
                    || (b.min[1] - bounds.max[1]).abs() < TOL_MM;
                size[2] > TOL_MM && size[0] < TOL_MM && size[1] < TOL_MM && outer_x && outer_y
            }
            "horizontal" => size[2] <= TOL_MM && (size[0] > TOL_MM || size[1] > TOL_MM),
            "top" => size[2] <= TOL_MM && b.min[2] >= bounds.max[2] - TOL_MM,
            "bottom" => size[2] <= TOL_MM && b.max[2] <= bounds.min[2] + TOL_MM,
            "x" => size[1] <= TOL_MM && size[2] <= TOL_MM && size[0] > TOL_MM,
            "y" => size[0] <= TOL_MM && size[2] <= TOL_MM && size[1] > TOL_MM,
            "z" => size[0] <= TOL_MM && size[1] <= TOL_MM && size[2] > TOL_MM,
            _ => false,
        }
    }
}

fn box_edge_incidence() -> Vec<Vec<usize>> {
    vec![
        vec![2, 4],
        vec![3, 4],
        vec![2, 5],
        vec![3, 5],
        vec![0, 4],
        vec![1, 4],
        vec![0, 5],
        vec![1, 5],
        vec![0, 2],
        vec![1, 2],
        vec![0, 3],
        vec![1, 3],
    ]
}

impl ExtrudeShape {
    fn edge_face_incidence_for_extrude(&self) -> Vec<Vec<usize>> {
        extrude_edge_incidence(self)
    }
}

fn extrude_edge_incidence(shape: &ExtrudeShape) -> Vec<Vec<usize>> {
    let total_segments: usize = shape.profile.loops().map(|(l, _)| l.segments.len()).sum();
    let mut incidence = Vec::new();
    for segment in 0..total_segments {
        let side = 2 + segment;
        incidence.push(vec![side, 0]);
        incidence.push(vec![side, 1]);
    }
    let mut offset = 0usize;
    for (loop_value, _) in shape.profile.loops() {
        let count = loop_value.segments.len();
        if count == 1 && loop_value.segments[0].is_full_circle() {
            offset += count;
            continue;
        }
        for local in 0..count {
            let current = offset + local;
            let previous = offset + (local + count - 1) % count;
            incidence.push(vec![2 + previous, 2 + current]);
        }
        offset += count;
    }
    incidence
}

fn edge_query_error(code: &str, feature_id: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::new(code, message)
        .feature(feature_id)
        .with_param("edges")
}

fn parameter_error(feature_id: &str, param: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::invalid_parameter(param, message).feature(feature_id)
}

/// Resolve an `edges` selector to canonical ascending edge ordinals.
pub fn select_edges(
    shape: &Shape,
    selector: &Value,
    feature_id: &str,
    override_key: &str,
) -> Result<Vec<SelectedEdge>, WorkerError> {
    if let Value::String(keyword) = selector {
        let edges: Vec<SelectedEdge> = (0..shape.edge_count())
            .filter(|index| shape.edge_matches_keyword(*index, keyword))
            .map(|index| SelectedEdge {
                index,
                override_value: None,
            })
            .collect();
        if edges.is_empty() {
            return Err(edge_query_error(
                "EDGE_QUERY_MISSING",
                feature_id,
                format!("no edges match selector `{keyword}`"),
            ));
        }
        return Ok(edges);
    }
    let queries = selector.as_array().ok_or_else(|| {
        parameter_error(
            feature_id,
            "edges",
            "edge selector must be a keyword string or a query list",
        )
    })?;
    let roles = shape.role_faces();
    let incidence = shape.edge_face_incidence();
    let mut selected = BTreeMap::<usize, Option<f64>>::new();
    for (query_index, query) in queries.iter().enumerate() {
        let object = query.as_object().ok_or_else(|| {
            parameter_error(
                feature_id,
                "edges",
                format!("edge query {query_index} must be an object"),
            )
        })?;
        let mut found = Vec::<usize>::new();
        let push_unique = |edge: usize, found: &mut Vec<usize>| {
            if !found.contains(&edge) {
                found.push(edge);
            }
        };
        if let Some(between) = object.get("between") {
            let pair = between
                .as_array()
                .filter(|items| items.len() == 2)
                .ok_or_else(|| {
                    parameter_error(
                        feature_id,
                        "edges",
                        format!("edge query {query_index} `between` needs two roles"),
                    )
                })?;
            let role_a = pair[0].as_str().ok_or_else(|| {
                parameter_error(
                    feature_id,
                    "edges",
                    format!("edge query {query_index} `between` roles must be strings"),
                )
            })?;
            let role_b = pair[1].as_str().ok_or_else(|| {
                parameter_error(
                    feature_id,
                    "edges",
                    format!("edge query {query_index} `between` roles must be strings"),
                )
            })?;
            let faces_a = roles.get(role_a).map(Vec::as_slice).unwrap_or(&[]);
            let faces_b = roles.get(role_b).map(Vec::as_slice).unwrap_or(&[]);
            if !faces_a.is_empty() && !faces_b.is_empty() {
                for (edge, incident) in incidence.iter().enumerate() {
                    let mut shared = false;
                    for (ia, face_a) in incident.iter().enumerate() {
                        if !faces_a.contains(face_a) {
                            continue;
                        }
                        for (ib, face_b) in incident.iter().enumerate() {
                            if ia == ib || !faces_b.contains(face_b) {
                                continue;
                            }
                            shared = true;
                            break;
                        }
                        if shared {
                            break;
                        }
                    }
                    if shared {
                        push_unique(edge, &mut found);
                    }
                }
            }
        } else if let Some(of) = object.get("of") {
            let role = of.as_str().ok_or_else(|| {
                parameter_error(
                    feature_id,
                    "edges",
                    format!("edge query {query_index} `of` must be a role string"),
                )
            })?;
            let keyword = match object.get("keyword") {
                None | Some(Value::Null) => None,
                Some(Value::String(keyword)) => Some(keyword.as_str()),
                Some(_) => {
                    return Err(parameter_error(
                        feature_id,
                        "edges",
                        format!("edge query {query_index} `keyword` must be a string"),
                    ));
                }
            };
            let faces = roles.get(role).map(Vec::as_slice).unwrap_or(&[]);
            if !faces.is_empty() {
                for (edge, incident) in incidence.iter().enumerate() {
                    if !incident.iter().any(|face| faces.contains(face)) {
                        continue;
                    }
                    if let Some(keyword) = keyword
                        && !shape.edge_matches_keyword(edge, keyword)
                    {
                        continue;
                    }
                    push_unique(edge, &mut found);
                }
            }
        } else {
            return Err(parameter_error(
                feature_id,
                "edges",
                format!("edge query {query_index} needs `between` or `of`"),
            ));
        }
        found.sort_unstable();
        if found.is_empty() {
            return Err(edge_query_error(
                "EDGE_QUERY_MISSING",
                feature_id,
                format!("edge query {} resolved no edges", query),
            ));
        }
        if let Some(count) = object.get("count") {
            let expected = count.as_u64().filter(|value| *value >= 1).ok_or_else(|| {
                parameter_error(
                    feature_id,
                    "edges",
                    format!("edge query {query_index} `count` must be a positive integer"),
                )
            })? as usize;
            if found.len() != expected {
                return Err(edge_query_error(
                    "EDGE_QUERY_AMBIGUOUS",
                    feature_id,
                    format!(
                        "edge query {} resolved {} edges, expected {expected}",
                        query,
                        found.len()
                    ),
                ));
            }
        }
        let override_value = match object.get(override_key) {
            None | Some(Value::Null) => None,
            Some(value) => {
                let number = value
                    .as_f64()
                    .filter(|value| value.is_finite() && *value > 0.0);
                let number = number.ok_or_else(|| {
                    parameter_error(
                        feature_id,
                        override_key,
                        format!(
                            "edge query {query_index} `{override_key}` must be a positive finite length"
                        ),
                    )
                })?;
                Some(number)
            }
        };
        for edge in found {
            let entry = selected.entry(edge).or_insert(None);
            if override_value.is_some() {
                *entry = override_value;
            }
        }
    }
    if selected.is_empty() {
        return Err(edge_query_error(
            "EDGE_QUERY_MISSING",
            feature_id,
            "edge query list resolved no edges",
        ));
    }
    Ok(selected
        .into_iter()
        .map(|(index, override_value)| SelectedEdge {
            index,
            override_value,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Finish dispatch
// ---------------------------------------------------------------------------

fn unsupported_finish(
    feature_id: &str,
    kind: &str,
    shape: &Shape,
    reason: impl Into<String>,
) -> WorkerError {
    WorkerError::new(
        "UNSUPPORTED_OPERATION",
        format!(
            "Feature `{feature_id}` ({kind}) cannot finish {}: {}",
            shape.kind(),
            reason.into()
        ),
    )
    .feature(feature_id)
}

fn parse_finish_length(
    params: &Map<String, Value>,
    param: &str,
    feature_id: &str,
    kind: &str,
) -> Result<f64, WorkerError> {
    let value = params
        .get(param)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0);
    value.ok_or_else(|| {
        parameter_error(
            feature_id,
            param,
            format!(
                "Feature `{feature_id}` ({kind}) parameter `{param}` must be a positive finite length"
            ),
        )
    })
}

fn box_edge_support_bound(base: &BoxShape, edge_index: usize) -> f64 {
    if edge_index >= 12 {
        return f64::INFINITY;
    }
    let (p0, p1) = base.edge_endpoints(edge_index);
    let tangent = crate::geometry::normalize(sub(p1, p0));
    let incidence = box_edge_incidence();
    let corners = base.corners();
    let mut best = f64::INFINITY;
    for face in &incidence[edge_index] {
        let normal = BoxShape::face_normals()[*face];
        let direction = crate::geometry::normalize(crate::geometry::cross(normal, tangent));
        if dot(direction, direction).sqrt() <= 1.0e-9 {
            continue;
        }
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for corner in &corners {
            let value = dot(*corner, direction);
            low = low.min(value);
            high = high.max(value);
        }
        let mid = scale(add(p0, p1), 0.5);
        let projected = dot(mid, direction);
        if projected < low - TOL_MM || projected > high + TOL_MM {
            continue;
        }
        best = best.min((projected - low).max(high - projected));
    }
    best
}

fn box_selected_radii<'a>(
    base: &BoxShape,
    selected: &'a [SelectedEdge],
    base_value: f64,
) -> Vec<(usize, f64)> {
    selected
        .iter()
        .map(|edge| {
            let _ = base;
            (edge.index, edge.override_value.unwrap_or(base_value))
        })
        .collect()
}

fn box_overlap_pair(
    base: &BoxShape,
    selected: &[(usize, f64)],
) -> Option<(usize, usize, f64)> {
    let incidence = box_edge_incidence();
    for (i, &(edge_a, radius_a)) in selected.iter().enumerate() {
        for &(edge_b, radius_b) in selected.iter().skip(i + 1) {
            let (a0, a1) = base.edge_endpoints(edge_a);
            let (b0, b1) = base.edge_endpoints(edge_b);
            let mut axis_a = 0usize;
            loop {
                if (a1[axis_a] - a0[axis_a]).abs() > TOL_MM {
                    break;
                }
                axis_a += 1;
                if axis_a == 3 {
                    break;
                }
            }
            let mut axis_b = 0usize;
            loop {
                if (b1[axis_b] - b0[axis_b]).abs() > TOL_MM {
                    break;
                }
                axis_b += 1;
                if axis_b == 3 {
                    break;
                }
            }
            if axis_a != axis_b {
                continue;
            }
            let shared_face = incidence[edge_a]
                .iter()
                .any(|face| incidence[edge_b].contains(face));
            if !shared_face {
                continue;
            }
            let mut separation = 0.0;
            for axis in 0..3 {
                if axis == axis_a {
                    continue;
                }
                let delta = (a0[axis] - b0[axis]).abs();
                if delta > TOL_MM {
                    separation = if separation == 0.0 { delta } else { separation.min(delta) };
                }
            }
            if separation > 0.0 && radius_a + radius_b > separation + TOL_MM {
                return Some((edge_a, edge_b, separation));
            }
        }
    }
    None
}

fn fillet_overlap_error(feature_id: &str, radius: f64, first: usize, second: usize, separation: f64) -> WorkerError {
    WorkerError::new(
        "FILLET_OVERLAP",
        format!(
            "Feature `{feature_id}` (fillet) failed [params: radius={radius}]: adjacent blends on edges {first} and {second} overlap across a {separation} mm face; no fillet radius was substituted"
        ),
    )
    .feature(feature_id)
    .with_param("radius")
}

fn fillet_smooth_error(feature_id: &str) -> WorkerError {
    WorkerError::new(
        "FILLET_EDGE_SMOOTH",
        format!(
            "Feature `{feature_id}` (fillet) failed: fillet cannot blend a G1-continuous edge"
        ),
    )
    .feature(feature_id)
    .with_param("edges")
}

fn edge_query_all_top_cap(selected: &[SelectedEdge], segment_count: usize, cap_face: usize) -> bool {
    if selected.len() != segment_count {
        return false;
    }
    if cap_face == 1 {
        selected.iter().all(|edge| edge.index < 2 * segment_count && edge.index % 2 == 1)
    } else {
        selected.iter().all(|edge| edge.index < 2 * segment_count && edge.index % 2 == 0)
    }
}

/// If `selected` consists of all edges of the start (bottom) cap, all edges of
/// the end (top) cap, or both caps of a single-loop extrude, return
/// `(do_bottom, do_top)`.
fn edge_query_rim_caps(selected: &[SelectedEdge], segment_count: usize) -> Option<(bool, bool)> {
    if selected.is_empty() || selected.iter().any(|edge| edge.index >= 2 * segment_count) {
        return None;
    }
    let mut bottom = 0usize;
    let mut top = 0usize;
    for edge in selected {
        if edge.index % 2 == 0 {
            bottom += 1;
        } else {
            top += 1;
        }
    }
    let do_bottom = bottom == segment_count;
    let do_top = top == segment_count;
    if (bottom == 0 || do_bottom) && (top == 0 || do_top) && (do_bottom || do_top) {
        Some((do_bottom, do_top))
    } else {
        None
    }
}

fn uniform_finish_value(selected: &[SelectedEdge], base_value: f64) -> Option<f64> {
    let first = selected.first()?.override_value.unwrap_or(base_value);
    selected
        .iter()
        .all(|edge| (edge.override_value.unwrap_or(base_value) - first).abs() <= TOL_MM)
        .then_some(first)
}

pub fn apply_finish(
    existing: &Shape,
    kind: &str,
    feature_id: &str,
    params: &Map<String, Value>,
) -> Result<Shape, WorkerError> {
    let supported = match (kind, existing) {
        ("chamfer", Shape::Extrude(base)) => circular_extrude_loops(base).is_some(),
        ("chamfer", Shape::Box(_) | Shape::Cone(_)) => true,
        ("chamfer", Shape::BoxWithHoles(_)) => true,
        ("chamfer", Shape::ShellBox(_)) => true,
        ("fillet", Shape::Extrude(_)) => true,
        ("fillet", Shape::Box(_)) => true,
        ("fillet", Shape::BoxWithHoles(_)) => true,
        ("fillet", Shape::Cylinder(_)) => true,
        ("fillet", Shape::Filleted(_)) => true,
        ("fillet", Shape::Brep(_)) => true,
        ("fillet", Shape::ProfiledBox(shape)) => matches!(
            shape.kind,
            ProfiledBoxKind::HolePattern { .. } | ProfiledBoxKind::Rounded { .. }
        ),
        _ => false,
    };
    let override_key = if kind == "fillet" {
        "radius"
    } else {
        "distance"
    };
    let selector_value = params.get("edges").filter(|value| !value.is_null());
    // A shape the finishes cannot address directly (a compound whose cuts
    // are still deferred, say) is finished as its B-rep solid when it has
    // one, so selectors see the edges the cuts actually leave.
    if !supported
        && matches!(existing, Shape::Compound(_))
        && let Some(brep) = crate::brep_build::to_brep(existing)
    {
        return apply_finish(&Shape::Brep(Box::new(brep)), kind, feature_id, params);
    }
    // Whole cap rim loops of a straight-polygon extrude are chamfered
    // directly into an exact planar-bevel B-rep solid (works for both convex
    // and concave polygon corners, and supports bottom, top, or both rims).
    if kind == "chamfer"
        && !supported
        && let Shape::Extrude(base) = existing
        && let Some(selector) = selector_value
        && base.profile.holes.is_empty()
        && base
            .profile
            .outer
            .segments
            .iter()
            .all(|seg| matches!(seg, ProfileSegment::Line { .. }))
    {
        let selected = select_edges(existing, selector, feature_id, override_key)?;
        let distance = parse_finish_length(params, override_key, feature_id, kind)?;
        if let Some((do_bottom, do_top)) =
            edge_query_rim_caps(&selected, base.profile.outer.segments.len())
            && let Some(value) = uniform_finish_value(&selected, distance)
            && let Some(brep) = crate::brep_build::build_polygon_rim_chamfer(
                base, value, do_bottom, do_top, feature_id,
            )
        {
            return Ok(Shape::Brep(Box::new(brep)));
        }
    }
    // Whole cap rim loops of a B-rep (or of an extrude the circular-rim path
    // cannot chamfer) are chamfered through an exact envelope cut.
    if kind == "chamfer"
        && !supported
        && let Some(selector) = selector_value
        && let Some(brep) = match existing {
            Shape::Brep(brep) => Some((**brep).clone()),
            Shape::Extrude(_) => crate::brep_build::to_brep(existing),
            _ => None,
        }
    {
        let brep_shape = Shape::Brep(Box::new(brep.clone()));
        let selected = select_edges(&brep_shape, selector, feature_id, override_key)?;
        let distance = parse_finish_length(params, override_key, feature_id, kind)?;
        if let Some(result) =
            crate::prism::cap_chamfer(&brep_shape, &brep, &selected, distance, feature_id)
        {
            return result;
        }
    }
    if !supported {
        if let Some(selector) = selector_value {
            let _ = select_edges(existing, selector, feature_id, override_key)?;
        }
        return Err(unsupported_finish(
            feature_id,
            kind,
            existing,
            "the candidate kernel supports box chamfers, holed-box rim chamfers, rim chamfers on extrudes of circles and concave extrude-profile fillets",
        ));
    }
    // Preserve the legacy unsupported empty-parameter fillet response.
    if kind == "fillet"
        && matches!(existing, Shape::Box(_))
        && params.get("radius").is_none()
        && selector_value.is_none()
    {
        return Err(unsupported_finish(
            feature_id,
            kind,
            existing,
            "the fillet on a box must select all four outer vertical edges",
        ));
    }
    let selector = selector_value.cloned().unwrap_or_else(|| json!("all"));
    let selected = select_edges(existing, &selector, feature_id, override_key)?;
    if kind == "fillet"
        && let Shape::Filleted(shape) = existing
        && selected
            .iter()
            .any(|edge| shape.edge_is_smooth(edge.index))
    {
        return Err(fillet_smooth_error(feature_id));
    }
    let base_value = parse_finish_length(params, override_key, feature_id, kind)?;
    if kind == "fillet" {
        match existing {
            Shape::Box(base) => {
                let radii = box_selected_radii(base, &selected, base_value);
                let mut bound = f64::INFINITY;
                for &(edge, radius) in &radii {
                    let edge_bound = box_edge_support_bound(base, edge);
                    if edge_bound.is_finite() {
                        bound = bound.min(edge_bound);
                    }
                    if edge_bound.is_finite() && radius > edge_bound + TOL_MM {
                        let size = base.size();
                        return Err(WorkerError::new(
                            "FILLET_RADIUS_TOO_LARGE",
                            format!(
                                "Feature `{feature_id}` (fillet) failed [params: radius={radius}]: fillet could not be built: radius={radius} mm on {} selected edges; maximum supported radius is {edge_bound} mm; part bounds {} x {} x {} mm; no fillet radius was substituted",
                                selected.len(), size[0], size[1], size[2]
                            ),
                        )
                        .feature(feature_id)
                        .with_param("radius"));
                    }
                }
                let _ = bound;
                if selected.len() == 4
                    && selected
                        .iter()
                        .all(|edge| existing.edge_matches_keyword(edge.index, "outer_vertical"))
                {
                    let radius =
                        outer_vertical_fillet_radius(existing, &selected, base_value, feature_id)?;
                    return ProfiledBoxShape::rounded(
                        base,
                        Vec::new(),
                        None,
                        radius,
                        feature_id,
                        kind,
                    )
                    .map(Shape::ProfiledBox);
                }
                if let Some((first, second, separation)) = box_overlap_pair(base, &radii) {
                    let radius = radii
                        .iter()
                        .map(|(_, value)| *value)
                        .fold(base_value, f64::max);
                    return Err(fillet_overlap_error(
                        feature_id,
                        radius,
                        first,
                        second,
                        separation,
                    ));
                }
                if selected.len() == 1 {
                    let edge = &selected[0];
                    let radius = edge.override_value.unwrap_or(base_value);
                    return fillet::single_box_edge(base, edge.index, radius, feature_id)
                        .map(|shape| Shape::Filleted(Box::new(shape)));
                }
                if selected.len() == 12 {
                    let first = selected[0].override_value.unwrap_or(base_value);
                    if selected
                        .iter()
                        .all(|edge| (edge.override_value.unwrap_or(base_value) - first).abs() <= TOL_MM)
                    {
                        return fillet::all_edges_box(base, first, feature_id)
                            .map(|shape| Shape::Filleted(Box::new(shape)));
                    }
                }
                if selected.len() == 3 {
                    let endpoints: Vec<([f64; 3], [f64; 3])> = selected
                        .iter()
                        .map(|edge| base.edge_endpoints(edge.index))
                        .collect();
                    let mut common = None;
                    for point in [endpoints[0].0, endpoints[0].1] {
                        if endpoints.iter().all(|(a, b)| {
                            distance(point, *a) <= 1.0e-7 || distance(point, *b) <= 1.0e-7
                        }) {
                            common = Some(point);
                            break;
                        }
                    }
                    if let Some(point) = common {
                        let mut signs = [0.0; 3];
                        for axis in 0..3 {
                            signs[axis] = if (point[axis] - base.max[axis]).abs()
                                <= (point[axis] - base.min[axis]).abs()
                            {
                                1.0
                            } else {
                                -1.0
                            };
                        }
                        let mut radii = [0.0; 3];
                        for (slot, edge) in selected.iter().enumerate() {
                            let (a, b) = endpoints[slot];
                            let mut varying = 0usize;
                            for axis in 0..3 {
                                if (b[axis] - a[axis]).abs() > TOL_MM {
                                    varying = axis;
                                }
                            }
                            radii[varying] = edge.override_value.unwrap_or(base_value);
                        }
                        if radii.iter().all(|value| *value > 0.0) {
                            return fillet::corner_box(base, signs, radii, feature_id)
                                .map(|shape| Shape::Filleted(Box::new(shape)));
                        }
                    }
                }
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "the requested box edge selection is not supported by the candidate kernel",
                ));
            }
            Shape::BoxWithHoles(base) => {
                if selected.len() == 4
                    && selected
                        .iter()
                        .all(|edge| existing.edge_matches_keyword(edge.index, "outer_vertical"))
                {
                    if base.hole.axis_index() != 2 {
                        return Err(unsupported_finish(
                            feature_id,
                            kind,
                            existing,
                            "outer vertical fillets currently require a z-axis through hole",
                        ));
                    }
                    let radius =
                        outer_vertical_fillet_radius(existing, &selected, base_value, feature_id)?;
                    let holes = vec![([base.hole.at[0], base.hole.at[1]], base.hole.radius)];
                    return ProfiledBoxShape::rounded(
                        &base.base,
                        holes,
                        Some(&base.hole.feature_id),
                        radius,
                        feature_id,
                        kind,
                    )
                    .map(Shape::ProfiledBox);
                }
                if selected.len() == 1 && matches!(selected[0].index, 12 | 13) {
                    let edge = &selected[0];
                    let radius = edge.override_value.unwrap_or(base_value);
                    return fillet::holed_box_rim(base, radius, edge.index == 13, feature_id)
                        .map(|shape| Shape::Filleted(Box::new(shape)));
                }
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "the holed-box fillet selection is not supported by the candidate kernel",
                ));
            }
            Shape::Cylinder(base) => {
                if selected.len() == 2
                    && selected.iter().any(|e| e.index == 0)
                    && selected.iter().any(|e| e.index == 1)
                {
                    let radius = selected[0].override_value.unwrap_or(base_value);
                    if (radius - selected[1].override_value.unwrap_or(base_value)).abs() > TOL_MM {
                        return Err(unsupported_finish(
                            feature_id,
                            kind,
                            existing,
                            "both rims require the same radius",
                        ));
                    }
                    if radius >= base.radius - TOL_MM || 2.0 * radius >= base.height - TOL_MM {
                        return Err(map_fillet_error(
                            cadpad_kernel::fillet::FilletError::FaceConsumed {
                                detail: "rim fillets consume the cap or overlap".into(),
                            },
                            feature_id,
                            radius,
                        ));
                    }
                    let rounded = crate::brep_build::rounded_cylinder(base, radius, feature_id)
                        .ok_or_else(|| {
                            unsupported_finish(
                                feature_id,
                                kind,
                                existing,
                                "cannot construct cylinder rim blends",
                            )
                        })?;
                    return Ok(Shape::Brep(Box::new(rounded)));
                }
                let edge = if selected.len() == 1 {
                    &selected[0]
                } else {
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "a single cylinder rim edge must be selected",
                    ));
                };
                if !matches!(edge.index, 0 | 1) {
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "only a cylinder rim edge can be filleted",
                    ));
                }
                let radius = edge.override_value.unwrap_or(base_value);
                return fillet::cylinder_rim(base, radius, edge.index == 1, feature_id)
                    .map(|shape| Shape::Filleted(Box::new(shape)));
            }
            Shape::Brep(brep) => {
                let result = apply_fillet_brep(brep, existing, &selected, base_value, feature_id);
                if let Err(error) = &result
                    && error.code == "UNSUPPORTED_OPERATION"
                    && let Some(prism) =
                        crate::prism::prism_fillet(brep, &selected, base_value, feature_id)
                {
                    return prism;
                }
                return result;
            }
            Shape::ProfiledBox(shape) => {
                let ProfiledBoxKind::HolePattern {
                    feature_id: hole_feature_id,
                    radius: hole_radius,
                    centers,
                } = &shape.kind
                else {
                    if let ProfiledBoxKind::Rounded {
                        finish_id: previous_finish,
                        ..
                    } = &shape.kind
                    {
                        let segment_count = shape.extrude.profile.outer.segments.len();
                        if edge_query_all_top_cap(&selected, segment_count, 1) {
                            let first = selected[0].override_value.unwrap_or(base_value);
                            if selected.iter().all(|edge| {
                                (edge.override_value.unwrap_or(base_value) - first).abs() <= TOL_MM
                            }) {
                                return fillet::rim_extrude_from_extrude(
                                    &shape.extrude,
                                    first,
                                    feature_id,
                                    vec![previous_finish.clone()],
                                    Some(shape.base.feature_id.clone()),
                                )
                                .map(|shape| Shape::Filleted(Box::new(shape)));
                            }
                        }
                    }
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "the profiled box already has filleted vertical edges",
                    ));
                };
                if selected.len() != 4
                    || !selected
                        .iter()
                        .all(|edge| existing.edge_matches_keyword(edge.index, "outer_vertical"))
                {
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "the fillet on a box must select all four outer vertical edges",
                    ));
                }
                let radius =
                    outer_vertical_fillet_radius(existing, &selected, base_value, feature_id)?;
                let holes = centers
                    .iter()
                    .map(|center| (*center, *hole_radius))
                    .collect();
                return ProfiledBoxShape::rounded(
                    &shape.base,
                    holes,
                    Some(hole_feature_id),
                    radius,
                    feature_id,
                    kind,
                )
                .map(Shape::ProfiledBox);
            }
            Shape::Extrude(base) => {
                let segment_count = base.profile.outer.segments.len();
                if selected.len() == 1 {
                    let edge = &selected[0];
                    let value = edge.override_value.unwrap_or(base_value);
                    if edge.index < 2 * segment_count {
                        return Err(unsupported_finish(
                            feature_id,
                            kind,
                            existing,
                            "a single concave profile edge must be selected",
                        ));
                    }
                    return FilletedExtrudeShape::new(base, edge.index, value, feature_id)
                        .map(Shape::FilletedExtrude);
                }
                // Whole cap rim fillet (bottom, top, or both) on a straight-polygon extrude.
                if base.profile.holes.is_empty()
                    && base
                        .profile
                        .outer
                        .segments
                        .iter()
                        .all(|seg| matches!(seg, ProfileSegment::Line { .. }))
                    && let Some((do_bottom, do_top)) = edge_query_rim_caps(&selected, segment_count)
                {
                    let Some(radius) = uniform_finish_value(&selected, base_value) else {
                        return Err(parameter_error(
                            feature_id,
                            "radius",
                            "fillet radii on the rim edges must agree",
                        ));
                    };
                    let brep = crate::brep_build::build_polygon_rim_fillet(
                        base, radius, do_bottom, do_top, feature_id,
                    )
                    .ok_or_else(|| {
                        WorkerError::new(
                            "FILLET_RADIUS_TOO_LARGE",
                            format!(
                                "Feature `{feature_id}` (fillet) failed [params: radius={radius}]: fillet could not be built: radius={radius} mm does not fit the selected rim; no fillet radius was substituted"
                            ),
                        )
                        .feature(feature_id)
                        .with_param("radius")
                    })?;
                    return Ok(Shape::Brep(Box::new(brep)));
                }
                // Mixed inner concave edge + full end-cap rim fillet (F9).
                let mut rim_radius: Option<f64> = None;
                let mut inner_edge: Option<&SelectedEdge> = None;
                let mut cap_edges = 0usize;
                for edge in &selected {
                    if edge.index < 2 * segment_count {
                        if edge.index % 2 != 1 {
                            return Err(unsupported_finish(
                                feature_id,
                                kind,
                                existing,
                                "top rim fillet currently requires the end cap edges",
                            ));
                        }
                        cap_edges += 1;
                        let value = edge.override_value.unwrap_or(base_value);
                        if let Some(existing_radius) = rim_radius {
                            if (existing_radius - value).abs() > TOL_MM {
                                return Err(parameter_error(
                                    feature_id,
                                    "radius",
                                    "fillet radii on the top rim edges must agree",
                                ));
                            }
                        } else {
                            rim_radius = Some(value);
                        }
                    } else if inner_edge.is_none() {
                        inner_edge = Some(edge);
                    } else {
                        return Err(unsupported_finish(
                            feature_id,
                            kind,
                            existing,
                            "a single concave profile edge must be selected",
                        ));
                    }
                }
                if cap_edges != segment_count {
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "a single concave profile edge must be selected",
                    ));
                }
                let Some(inner) = inner_edge else {
                    return Err(unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "a single concave profile edge must be selected",
                    ));
                };
                let inner_radius = inner.override_value.unwrap_or(base_value);
                let inner_shape =
                    FilletedExtrudeShape::new(base, inner.index, inner_radius, feature_id)?;
                return fillet::rim_extrude_from_extrude(
                    &inner_shape.extrude,
                    rim_radius.unwrap_or(base_value),
                    feature_id,
                    Vec::new(),
                    None,
                )
                .map(|shape| Shape::Filleted(Box::new(shape)));
            }
            Shape::Filleted(_) => {
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "the filleted shape does not support another fillet pass",
                ));
            }
            _ => {}
        }
    }
    if kind == "chamfer" && let Shape::Cone(cone) = existing {
        return chamfer_cone(cone, &selected, base_value, feature_id);
    }
    if kind == "chamfer"
        && let Shape::Extrude(base) = existing
    {
        return chamfer_circular_extrude(base, &selected, base_value, feature_id);
    }
    if kind == "chamfer"
        && matches!(
            existing,
            Shape::Box(_) | Shape::BoxWithHoles(_) | Shape::ProfiledBox(_)
        )
        && matches!(existing, Shape::Box(_) | Shape::BoxWithHoles(_))
        && selected.len() != 1
    {
        return Err(unsupported_finish(
            feature_id,
            kind,
            existing,
            "a single box edge must be selected",
        ));
    }
    match existing {
        Shape::Box(base) => {
            if selected.len() != 1 {
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "a single box edge must be selected",
                ));
            }
            let edge = &selected[0];
            let value = edge.override_value.unwrap_or(base_value);
            chamfer_box(base, edge.index, value, feature_id).map(Shape::ChamferedBox)
        }
        Shape::BoxWithHoles(base) => {
            if selected.len() != 1 || !matches!(selected[0].index, 12 | 13) {
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "only the top or bottom through-hole rim can be chamfered",
                ));
            }
            let edge = &selected[0];
            let value = edge.override_value.unwrap_or(base_value);
            ChamferedHoledBoxShape::new(base, value, feature_id, edge.index == 13)
                .map(Shape::ChamferedHoledBox)
        }
        Shape::ProfiledBox(shape) => {
            let ProfiledBoxKind::HolePattern {
                feature_id: hole_feature_id,
                radius: hole_radius,
                centers,
            } = &shape.kind
            else {
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "the profiled box already has filleted vertical edges",
                ));
            };
            let radius = outer_vertical_fillet_radius(existing, &selected, base_value, feature_id)?;
            let holes = centers
                .iter()
                .map(|center| (*center, *hole_radius))
                .collect();
            ProfiledBoxShape::rounded(
                &shape.base,
                holes,
                Some(hole_feature_id),
                radius,
                feature_id,
                kind,
            )
            .map(Shape::ProfiledBox)
        }
        Shape::ShellBox(base) => {
            if !base.chamfer_selector_support() {
                return Err(unsupported_finish(
                    feature_id,
                    kind,
                    existing,
                    "the shelled box already has chamfered vertical edges",
                ));
            }
            let mut distances = [0.0f64; 4];
            for edge in &selected {
                let corner = base.outer_vertical_corner(edge.index).ok_or_else(|| {
                    unsupported_finish(
                        feature_id,
                        kind,
                        existing,
                        "only the four outer vertical box edges can be chamfered on a shelled box",
                    )
                })?;
                let value = edge.override_value.unwrap_or(base_value);
                if distances[corner] > 0.0 && (distances[corner] - value).abs() > TOL_MM {
                    return Err(parameter_error(
                        feature_id,
                        override_key,
                        "chamfer distances on the same shell corner must agree",
                    ));
                }
                distances[corner] = value;
            }
            if !distances.iter().any(|value| *value > 0.0) {
                return Err(edge_query_error(
                    "EDGE_QUERY_MISSING",
                    feature_id,
                    "no outer vertical shell edges were selected",
                ));
            }
            base.with_outer_vertical_chamfer(distances, feature_id)
                .map(Shape::ShellBox)
        }
        _ => unreachable!(),
    }
}

fn map_fillet_error(err: cadpad_kernel::fillet::FilletError, feature_id: &str, radius: f64) -> WorkerError {
    use cadpad_kernel::fillet::FilletError;
    match err {
        FilletError::InvalidRadius { .. }
        | FilletError::Overlap { .. }
        | FilletError::FaceConsumed { .. } => WorkerError::new(
            "FILLET_RADIUS_TOO_LARGE",
            format!("Feature `{feature_id}` (fillet) failed [params: radius={radius}]: {err}"),
        )
        .feature(feature_id)
        .with_param("radius"),
        other => WorkerError::new(
            "BUILD_FAILED",
            format!("Feature `{feature_id}` (fillet) failed: {other}"),
        )
        .feature(feature_id),
    }
}

fn apply_fillet_brep(
    brep: &crate::brep::BrepShape,
    existing: &Shape,
    selected: &[SelectedEdge],
    base_value: f64,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    use cadpad_kernel::fillet::{BoxSpec, fillet_box_edges, fillet_cylinder_rim};
    use cadpad_kernel::geom::SurfaceGeom;
    use cadpad_kernel::math::Point3;

    let radius = selected
        .first()
        .and_then(|e| e.override_value)
        .unwrap_or(base_value);
    if !selected
        .iter()
        .all(|e| (e.override_value.unwrap_or(base_value) - radius).abs() <= TOL_MM)
    {
        return Err(unsupported_finish(
            feature_id,
            "fillet",
            existing,
            "variable per-edge fillet radii are not supported on B-rep solids by the candidate kernel",
        ));
    }

    if brep.solid_count() == 1
        && brep.face_count() == 6
        && brep.edge_count() == 12
        && (0..6).all(|i| matches!(brep.face_surface(i), Some(SurfaceGeom::Plane(_))))
    {
        let bounds = brep.rotated_bounds(Mat3::IDENTITY);
        let box_vol = (bounds.max[0] - bounds.min[0])
            * (bounds.max[1] - bounds.min[1])
            * (bounds.max[2] - bounds.min[2]);
        if (brep.volume() - box_vol).abs() <= 1.0e-4 * box_vol.max(1.0) {
            let mut box_edges = Vec::with_capacity(selected.len());
            for edge in selected {
                let Some((p0, p1)) = brep.edge_line(edge.index) else {
                    return Err(unsupported_finish(
                        feature_id,
                        "fillet",
                        existing,
                        "selected edge is not a straight box edge",
                    ));
                };
                let mid = [
                    0.5 * (p0[0] + p1[0]),
                    0.5 * (p0[1] + p1[1]),
                    0.5 * (p0[2] + p1[2]),
                ];
                let d = [
                    (p1[0] - p0[0]).abs(),
                    (p1[1] - p0[1]).abs(),
                    (p1[2] - p0[2]).abs(),
                ];
                let axis = if d[0] >= d[1] && d[0] >= d[2] {
                    0
                } else if d[1] >= d[2] {
                    1
                } else {
                    2
                };
                let is_hi = |a: usize| {
                    (mid[a] - bounds.max[a]).abs() < (mid[a] - bounds.min[a]).abs()
                };
                let idx = match axis {
                    0 => match (is_hi(1), is_hi(2)) {
                        (false, false) => 0,
                        (true, false) => 1,
                        (true, true) => 2,
                        (false, true) => 3,
                    },
                    1 => match (is_hi(0), is_hi(2)) {
                        (false, false) => 4,
                        (true, false) => 5,
                        (true, true) => 6,
                        (false, true) => 7,
                    },
                    _ => match (is_hi(0), is_hi(1)) {
                        (false, false) => 8,
                        (true, false) => 9,
                        (true, true) => 10,
                        (false, true) => 11,
                    },
                };
                if !box_edges.iter().any(|(existing_idx, _)| *existing_idx == idx) {
                    box_edges.push((idx, edge.override_value.unwrap_or(base_value)));
                }
            }
            let spec = BoxSpec::new(
                Point3::new(bounds.min[0], bounds.min[1], bounds.min[2]),
                Point3::new(bounds.max[0], bounds.max[1], bounds.max[2]),
            );
            let result = fillet_box_edges(spec, &box_edges)
                .map_err(|err| map_fillet_error(err, feature_id, radius))?;
            let solid = result.stitch.solids.into_iter().next().ok_or_else(|| {
                WorkerError::new(
                    "BUILD_FAILED",
                    format!("Feature `{feature_id}` (fillet) produced no solid"),
                )
                .feature(feature_id)
            })?;
            let out = crate::brep::BrepShape::new(
                feature_id,
                result.stitch.topology,
                solid,
                std::collections::BTreeMap::new(),
            )?;
            return Ok(Shape::Brep(Box::new(out)));
        }
    }

    if brep.solid_count() == 1 && brep.face_count() == 3 {
        let mut cyl = None;
        let mut planes = 0usize;
        for i in 0..3 {
            match brep.face_surface(i) {
                Some(SurfaceGeom::Cylinder(c)) => cyl = Some(c),
                Some(SurfaceGeom::Plane(_)) => planes += 1,
                _ => {}
            }
        }
        if let Some(c) = cyl
            && planes == 2
        {
            let mut rims: Vec<(usize, f64)> = Vec::new();
            let axis_vec = c.axis.as_vector();
            for i in 0..brep.edge_count() {
                if let Some((center, _, _)) = brep.edge_circle(i) {
                    let t = (center[0] - c.origin.x) * axis_vec.x
                        + (center[1] - c.origin.y) * axis_vec.y
                        + (center[2] - c.origin.z) * axis_vec.z;
                    rims.push((i, t));
                }
            }
            if rims.len() == 2 {
                let min_t = rims[0].1.min(rims[1].1);
                let max_t = rims[0].1.max(rims[1].1);
                let height = max_t - min_t;
                let mut top = false;
                let mut bottom = false;
                for edge in selected {
                    let Some((_, t)) = rims.iter().find(|(idx, _)| *idx == edge.index) else {
                        return Err(unsupported_finish(
                            feature_id,
                            "fillet",
                            existing,
                            "only cylinder rim edges can be filleted",
                        ));
                    };
                    if (*t - max_t).abs() <= (*t - min_t).abs() {
                        top = true;
                    } else {
                        bottom = true;
                    }
                }
                let center = Point3::new(
                    c.origin.x + axis_vec.x * min_t,
                    c.origin.y + axis_vec.y * min_t,
                    c.origin.z + axis_vec.z * min_t,
                );
                let result = fillet_cylinder_rim(
                    center,
                    c.axis,
                    c.radius,
                    height,
                    top,
                    bottom,
                    radius,
                )
                .map_err(|err| map_fillet_error(err, feature_id, radius))?;
                let solid = result.stitch.solids.into_iter().next().ok_or_else(|| {
                    WorkerError::new(
                        "BUILD_FAILED",
                        format!("Feature `{feature_id}` (fillet) produced no solid"),
                    )
                    .feature(feature_id)
                })?;
                let out = crate::brep::BrepShape::new(
                    feature_id,
                    result.stitch.topology,
                    solid,
                    std::collections::BTreeMap::new(),
                )?;
                return Ok(Shape::Brep(Box::new(out)));
            }
        }
    }

    Err(unsupported_finish(
        feature_id,
        "fillet",
        existing,
        "fillet is only supported on box or cylinder B-rep solids by the candidate kernel",
    ))
}

/// Equal setbacks are measured along the cap and the sloping generator.
fn chamfer_cone(
    cone: &ConeShape,
    selected: &[SelectedEdge],
    distance: f64,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let setback = |rim: Option<usize>| {
        selected.iter().find(|edge| Some(edge.index) == rim)
            .map_or(0.0, |edge| edge.override_value.unwrap_or(distance))
    };
    let bottom = setback(cone.bottom_edge());
    let top = setback(cone.top_edge());
    let (r0, r1, h) = (cone.bottom_radius, cone.top_radius, cone.height);
    let slant = cone.slant();
    if bottom + top >= slant - TOL_MM
        || (bottom > 0.0 && bottom >= r0 - TOL_MM)
        || (top > 0.0 && top >= r1 - TOL_MM)
    {
        return Err(WorkerError::new(
            "CHAMFER_DISTANCE_TOO_LARGE",
            format!("Feature `{feature_id}` chamfers leave no cap or conical wall"),
        ).feature(feature_id).with_param("distance"));
    }
    let dr = (r1 - r0) / slant;
    let dz = h / slant;
    let mut points = vec![[0.0, 0.0]];
    if r0 > 0.0 {
        points.push([r0 - bottom, 0.0]);
    }
    if bottom > 0.0 {
        points.push([r0 + bottom * dr, bottom * dz]);
    }
    if top > 0.0 {
        points.push([r1 - top * dr, h - top * dz]);
    }
    if r1 > 0.0 {
        points.push([r1 - top, h]);
    }
    points.push([0.0, h]);
    let profile = Profile::parse(&json!({"kind":"polygon","points":points}), feature_id)?;
    crate::profile::RevolveShape::new(profile, cone.base, cone.axis, feature_id).map(Shape::Revolve)
}

// ---------------------------------------------------------------------------
// Rim chamfers on an extrude whose profile loops are all full circles
// ---------------------------------------------------------------------------

/// `(center, radius)` of every profile loop, outer first, when each loop is
/// one full circle. Such an extrude has only rim edges: per loop, edge `2k`
/// on the start cap and `2k + 1` on the end cap.
fn circular_extrude_loops(base: &ExtrudeShape) -> Option<Vec<([f64; 2], f64)>> {
    base.profile
        .loops()
        .map(|(loop_value, _)| match loop_value.segments.as_slice() {
            [segment @ ProfileSegment::Arc { center, radius, .. }] if segment.is_full_circle() => {
                Some((*center, *radius))
            }
            _ => None,
        })
        .collect()
}

/// A chamfered rim is a solid of revolution about the circle's own axis:
/// revolve the loop's (radius, height) section with its corners cut. The
/// outer loop gives the body; each hole gives a flared tool to subtract, or
/// for a single concentric hole the section is simply an annulus.
fn chamfer_circular_extrude(
    base: &ExtrudeShape,
    selected: &[SelectedEdge],
    base_value: f64,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let loops = circular_extrude_loops(base).ok_or_else(|| {
        unsupported_finish(
            feature_id,
            "chamfer",
            &Shape::Extrude(base.clone()),
            "only extrudes of full circles support rim chamfers",
        )
    })?;
    let mut distances = vec![[0.0_f64; 2]; loops.len()];
    for edge in selected {
        let (loop_index, cap) = (edge.index / 2, edge.index % 2);
        let slot = distances.get_mut(loop_index).ok_or_else(|| {
            parameter_error(feature_id, "edges", format!("edge {} is not a rim edge", edge.index))
        })?;
        slot[cap] = edge.override_value.unwrap_or(base_value);
    }
    let (s0, s1) = base.s_range();
    let height = s1 - s0;
    let too_large = |message: String| {
        WorkerError::new(
            "CHAMFER_DISTANCE_TOO_LARGE",
            format!("Feature `{feature_id}` (chamfer) failed: {message}; no distance was substituted"),
        )
        .feature(feature_id)
        .with_param("distance")
    };
    for (index, (&(_, radius), [start, end])) in loops.iter().zip(&distances).enumerate() {
        if start + end >= height - TOL_MM {
            return Err(too_large(format!(
                "chamfers of {start} mm and {end} mm on loop {index} leave no straight wall in a {height} mm extrude"
            )));
        }
        if index > 0 {
            continue;
        }
        if start.max(*end) >= radius - TOL_MM {
            return Err(too_large(format!(
                "a {} mm chamfer does not fit the {radius} mm outer radius",
                start.max(*end)
            )));
        }
    }
    let (outer_center, outer_radius) = loops[0];
    let [outer_start, outer_end] = distances[0];
    // Sections are (radius, height) polygons, counter-clockwise.
    let wall = |r: f64, d0: f64, d1: f64, inward: f64| -> Vec<[f64; 2]> {
        // Start cap corner then end cap corner of a wall at radius r; the
        // chamfer moves the cap edge by `inward * d` radially.
        let mut points = Vec::new();
        if d0 > 0.0 {
            points.push([r + inward * d0, s0]);
            points.push([r, s0 + d0]);
        } else {
            points.push([r, s0]);
        }
        if d1 > 0.0 {
            points.push([r, s1 - d1]);
            points.push([r + inward * d1, s1]);
        } else {
            points.push([r, s1]);
        }
        points
    };
    let revolve = |points: Vec<[f64; 2]>, center: [f64; 2], id: &str| -> Result<Shape, WorkerError> {
        let profile = Profile::parse(&json!({"kind": "polygon", "points": points}), feature_id)?;
        let at = base.map_point(center, 0.0);
        crate::profile::RevolveShape::new(profile, at, base.axis, id).map(Shape::Revolve)
    };
    let same_center = |c: [f64; 2]| (c[0] - outer_center[0]).hypot(c[1] - outer_center[1]) <= TOL_MM;
    if loops.len() == 2 && same_center(loops[1].0) {
        let (_, hole_radius) = loops[1];
        let [hole_start, hole_end] = distances[1];
        if hole_radius + hole_start.max(hole_end) >= outer_radius - outer_start.max(outer_end) - TOL_MM {
            return Err(too_large(
                "the hole and outer rim chamfers meet across the wall".to_owned(),
            ));
        }
        // Counter-clockwise: outer wall upward, hole wall downward.
        let mut points = wall(outer_radius, outer_start, outer_end, -1.0);
        let mut hole = wall(hole_radius, hole_start, hole_end, 1.0);
        hole.reverse();
        points.extend(hole);
        return revolve(points, outer_center, feature_id);
    }
    let mut points = vec![[0.0, s0]];
    points.extend(wall(outer_radius, outer_start, outer_end, -1.0));
    points.push([0.0, s1]);
    let mut body = revolve(points, outer_center, feature_id)?;
    for (index, (&(center, radius), &[start, end])) in loops.iter().zip(&distances).enumerate().skip(1) {
        // The tool overshoots both caps so the cut leaves no coplanar
        // slivers; a chamfer's 45 degree flare continues past its cap.
        let margin = height.max(1.0);
        let mut tool = vec![[0.0, s0 - margin]];
        if start > 0.0 {
            tool.push([radius + start + margin, s0 - margin]);
            tool.push([radius, s0 + start]);
        } else {
            tool.push([radius, s0 - margin]);
        }
        if end > 0.0 {
            tool.push([radius, s1 - end]);
            tool.push([radius + end + margin, s1 + margin]);
        } else {
            tool.push([radius, s1 + margin]);
        }
        tool.push([0.0, s1 + margin]);
        let tool = revolve(tool, center, &format!("{feature_id}/hole{index}"))?;
        body = crate::brep::brep_boolean(&body, &tool, cadpad_kernel::boolean::BooleanOp::Cut, feature_id)?;
    }
    Ok(body)
}

// ---------------------------------------------------------------------------
// Chamfered box (single straight box edge)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ChamferedBoxShape {
    pub base: BoxShape,
    pub extrude: ExtrudeShape,
    pub distance: f64,
    pub feature_id: String,
    pub surface_face: usize,
}

fn extrude_frame(axis: Axis) -> ([f64; 3], [f64; 3], [f64; 3]) {
    match axis {
        Axis::Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        Axis::NegZ => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
        Axis::X => ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        Axis::NegX => ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
        Axis::Y => ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        Axis::NegY => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
    }
}

fn signed_area_2d(points: &[[f64; 2]]) -> f64 {
    let mut area = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        area += a[0] * b[1] - a[1] * b[0];
    }
    0.5 * area
}

fn chamfer_box(
    base: &BoxShape,
    edge_index: usize,
    distance: f64,
    feature_id: &str,
) -> Result<ChamferedBoxShape, WorkerError> {
    if edge_index >= 12 {
        return Err(unsupported_finish(
            feature_id,
            "chamfer",
            &Shape::Box(base.clone()),
            "box edge is out of range",
        ));
    }
    let (p0, p1) = base.edge_endpoints(edge_index);
    let mut extrusion_axis = 0usize;
    for axis in 0..3 {
        if (p1[axis] - p0[axis]).abs() > TOL_MM {
            extrusion_axis = axis;
        }
    }
    let mut others = (0..3).filter(|axis| *axis != extrusion_axis);
    let axis_a = others.next().unwrap();
    let axis_b = others.next().unwrap();
    let min_a = base.min[axis_a];
    let max_a = base.max[axis_a];
    let min_b = base.min[axis_b];
    let max_b = base.max[axis_b];
    let width_a = max_a - min_a;
    let width_b = max_b - min_b;
    if distance >= width_a - TOL_MM || distance >= width_b - TOL_MM {
        return Err(WorkerError::new(
            "CHAMFER_DISTANCE_TOO_LARGE",
            format!(
                "Feature `{feature_id}` (chamfer) distance={distance} mm exceeds the support face boundary distance {} mm",
                width_a.min(width_b)
            ),
        )
        .feature(feature_id)
        .with_param("distance"));
    }
    let ca = p0[axis_a];
    let cb = p0[axis_b];
    let a_max = (ca - max_a).abs() < (ca - min_a).abs();
    let b_max = (cb - max_b).abs() < (cb - min_b).abs();
    let corner_index = match (a_max, b_max) {
        (false, false) => 0usize,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    };
    let corners = [
        [min_a, min_b],
        [max_a, min_b],
        [max_a, max_b],
        [min_a, max_b],
    ];
    let corner = corners[corner_index];
    let previous = corners[(corner_index + 3) % 4];
    let next = corners[(corner_index + 1) % 4];
    let unit = |from: [f64; 2], to: [f64; 2]| -> [f64; 2] {
        let dx = to[0] - from[0];
        let dy = to[1] - from[1];
        let length = (dx * dx + dy * dy).sqrt();
        [dx / length, dy / length]
    };
    let toward_prev = unit(corner, previous);
    let toward_next = unit(corner, next);
    let before = [
        corner[0] + toward_prev[0] * distance,
        corner[1] + toward_prev[1] * distance,
    ];
    let after = [
        corner[0] + toward_next[0] * distance,
        corner[1] + toward_next[1] * distance,
    ];
    let mut cross_plane = Vec::with_capacity(5);
    for index in 0..4 {
        if index == corner_index {
            cross_plane.push(before);
            cross_plane.push(after);
        } else {
            cross_plane.push(corners[index]);
        }
    }
    let axis = match extrusion_axis {
        0 => Axis::X,
        1 => Axis::Y,
        _ => Axis::Z,
    };
    let (u, v, _) = extrude_frame(axis);
    let mut at = [0.0; 3];
    at[extrusion_axis] = base.min[extrusion_axis];
    let height = base.max[extrusion_axis] - base.min[extrusion_axis];
    let map_uv = |point: [f64; 2]| -> [f64; 2] {
        let mut world = [0.0; 3];
        world[axis_a] = point[0];
        world[axis_b] = point[1];
        [dot(world, u), dot(world, v)]
    };
    let before_uv = map_uv(before);
    let after_uv = map_uv(after);
    let mut points_uv: Vec<[f64; 2]> = cross_plane.into_iter().map(map_uv).collect();
    if signed_area_2d(&points_uv) < 0.0 {
        points_uv.reverse();
    }
    let mut segments = Vec::with_capacity(points_uv.len());
    let mut chamfer_segment = None;
    for index in 0..points_uv.len() {
        let start = points_uv[index];
        let end = points_uv[(index + 1) % points_uv.len()];
        let same_pair = |a: [f64; 2], b: [f64; 2]| {
            (a[0] - b[0]).abs() <= 1.0e-9 && (a[1] - b[1]).abs() <= 1.0e-9
        };
        if (same_pair(start, before_uv) && same_pair(end, after_uv))
            || (same_pair(start, after_uv) && same_pair(end, before_uv))
        {
            chamfer_segment = Some(index);
        }
        segments.push(ProfileSegment::Line { start, end });
    }
    let chamfer_segment = chamfer_segment.ok_or_else(|| {
        WorkerError::simple("Chamfer bevel segment was not found in the cross-section")
    })?;
    let profile = Profile {
        outer: ProfileLoop { segments },
        holes: Vec::new(),
    };
    let extrude = ExtrudeShape::new(profile, at, axis, height, false, &base.feature_id);
    Ok(ChamferedBoxShape {
        base: base.clone(),
        extrude,
        distance,
        feature_id: feature_id.to_owned(),
        surface_face: 2 + chamfer_segment,
    })
}

impl ChamferedBoxShape {
    pub fn feature_id(&self) -> &str {
        &self.base.feature_id
    }

    pub fn fingerprint(&self) -> String {
        crate::geometry::sha256_hex_str(
            &json!({
                "kind": "chamfered_box",
                "base": self.base.fingerprint(),
                "distance": self.distance,
                "feature": self.feature_id,
                "surface_face": self.surface_face,
            })
            .to_string(),
        )
    }

    pub fn volume(&self) -> f64 {
        self.extrude.volume()
    }

    pub fn area(&self) -> f64 {
        self.extrude.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.extrude.mass_properties()
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.extrude.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.extrude.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.extrude.edge_geometries().len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.extrude.face_info(index)
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.extrude.edge_info(index)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.face_rotated_bounds(index, rotation)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.edge_rotated_bounds(index, rotation)
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Arc { center, radius, .. } => {
                let (_, _, d) = self.extrude.frame();
                let axis = match d {
                    [x, _, _] if x.abs() > 0.5 => {
                        if x > 0.0 {
                            Axis::X
                        } else {
                            Axis::NegX
                        }
                    }
                    [_, y, _] if y.abs() > 0.5 => {
                        if y > 0.0 {
                            Axis::Y
                        } else {
                            Axis::NegY
                        }
                    }
                    _ => Axis::Z,
                };
                Some((*center, *radius, axis))
            }
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.extrude.edge_geometries().get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.extrude.supports_local(direction)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let base = &self.base.feature_id;
        let mut roles = Vec::new();
        for index in 0..self.face_count() {
            let Some(normal) = self.face_info(index).normal else {
                continue;
            };
            let role = if (normal[0] - 1.0).abs() < 1.0e-9 {
                Some("x_max")
            } else if (normal[0] + 1.0).abs() < 1.0e-9 {
                Some("x_min")
            } else if (normal[1] - 1.0).abs() < 1.0e-9 {
                Some("y_max")
            } else if (normal[1] + 1.0).abs() < 1.0e-9 {
                Some("y_min")
            } else if (normal[2] - 1.0).abs() < 1.0e-9 {
                Some("top")
            } else if (normal[2] + 1.0).abs() < 1.0e-9 {
                Some("bottom")
            } else {
                None
            };
            if let Some(role) = role {
                roles.push((format!("{base}/{role}"), index));
                if role == "top" {
                    roles.push(("top".to_owned(), index));
                } else if role == "bottom" {
                    roles.push(("bottom".to_owned(), index));
                }
            }
        }
        roles.push((format!("{}/surface", self.feature_id), self.surface_face));
        roles
    }
}

// ---------------------------------------------------------------------------
// Chamfered box through-hole rim
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ChamferedHoledBoxShape {
    pub base: HoledBoxShape,
    pub distance: f64,
    pub feature_id: String,
    pub at_max: bool,
}

fn subtract_mass(total: MassProperties, removed: MassProperties) -> MassProperties {
    let volume = total.volume - removed.volume;
    let centroid = [
        (total.volume * total.centroid[0] - removed.volume * removed.centroid[0]) / volume,
        (total.volume * total.centroid[1] - removed.volume * removed.centroid[1]) / volume,
        (total.volume * total.centroid[2] - removed.volume * removed.centroid[2]) / volume,
    ];
    let total_shifted =
        parallel_axis_shift(total.inertia, total.volume, sub(total.centroid, centroid));
    let removed_shifted = parallel_axis_shift(
        removed.inertia,
        removed.volume,
        sub(removed.centroid, centroid),
    );
    let mut inertia = [[0.0; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            inertia[row][col] = total_shifted[row][col] - removed_shifted[row][col];
        }
    }
    MassProperties {
        volume,
        area: total.area,
        centroid,
        inertia,
    }
}

impl ChamferedHoledBoxShape {
    pub fn new(
        base: &HoledBoxShape,
        distance: f64,
        feature_id: &str,
        at_max: bool,
    ) -> Result<Self, WorkerError> {
        if !(distance.is_finite() && distance > 0.0) {
            return Err(parameter_error(
                feature_id,
                "distance",
                format!("Feature `{feature_id}` (chamfer) distance must be positive and finite"),
            ));
        }
        if base.hole.axis_index() != 2 {
            return Err(unsupported_finish(
                feature_id,
                "chamfer",
                &Shape::BoxWithHoles(base.clone()),
                "hole rim chamfers currently require a z-axis through hole",
            ));
        }
        let height = base.hole_extent();
        if distance >= height - TOL_MM {
            return Err(WorkerError::new(
                "CHAMFER_DISTANCE_TOO_LARGE",
                format!(
                    "Feature `{feature_id}` (chamfer) distance={distance} mm exceeds the box thickness {height} mm"
                ),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
        let radius = base.hole.radius;
        let [min_u, max_u, min_v, max_v] = base.rect_bounds_uv();
        let opening = radius + distance;
        if opening > (-min_u).min(max_u).min(-min_v).min(max_v) + TOL_MM {
            return Err(WorkerError::new(
                "CHAMFER_DISTANCE_TOO_LARGE",
                format!(
                    "Feature `{feature_id}` (chamfer) distance={distance} mm makes the rim exceed the box face"
                ),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
        Ok(Self {
            base: base.clone(),
            distance,
            feature_id: feature_id.to_owned(),
            at_max,
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.base.base.feature_id
    }

    fn height(&self) -> f64 {
        self.base.hole_extent()
    }

    pub(crate) fn radius(&self) -> f64 {
        self.base.hole.radius
    }

    fn axial_point(&self, t: f64) -> [f64; 3] {
        let axis = self.base.hole.positive_axis();
        let base_center = self.base.hole.center_on_plane(&self.base.base, false);
        add(base_center, scale(axis.direction(), t))
    }

    pub fn wall_range(&self) -> (f64, f64) {
        let height = self.height();
        if self.at_max {
            (0.0, height - self.distance)
        } else {
            (self.distance, height)
        }
    }

    /// `(t_low, t_high, radius_low, radius_high)` along the positive hole axis.
    pub fn cone_range(&self) -> (f64, f64, f64, f64) {
        let height = self.height();
        let radius = self.radius();
        if self.at_max {
            (
                height - self.distance,
                height,
                radius,
                radius + self.distance,
            )
        } else {
            (0.0, self.distance, radius + self.distance, radius)
        }
    }

    fn plate_axis_face(&self, face_index: usize) -> bool {
        let axis = self.base.hole.axis_index();
        face_index == 2 * axis || face_index == 2 * axis + 1
    }

    pub fn face_opening_radius(&self, face_index: usize) -> Option<f64> {
        if !self.plate_axis_face(face_index) {
            return None;
        }
        let axis = self.base.hole.axis_index();
        let is_max = face_index == 2 * axis + 1;
        if is_max == self.at_max {
            Some(self.radius() + self.distance)
        } else {
            Some(self.radius())
        }
    }

    pub(crate) fn circle_edge_spec(&self, edge_index: usize) -> Option<(f64, f64)> {
        let height = self.height();
        let radius = self.radius();
        let opening = radius + self.distance;
        match edge_index {
            12 => Some((0.0, if self.at_max { radius } else { opening })),
            13 => Some((
                if self.at_max {
                    height - self.distance
                } else {
                    self.distance
                },
                radius,
            )),
            14 => Some((height, if self.at_max { opening } else { radius })),
            _ => None,
        }
    }

    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        let mut incidence = box_edge_incidence();
        if self.at_max {
            incidence.push(vec![4, 6]);
            incidence.push(vec![6, 7]);
            incidence.push(vec![5, 7]);
        } else {
            incidence.push(vec![4, 7]);
            incidence.push(vec![7, 6]);
            incidence.push(vec![5, 6]);
        }
        incidence
    }

    pub fn fingerprint(&self) -> String {
        crate::geometry::sha256_hex_str(
            &json!({
                "kind": "chamfered_box_with_hole",
                "base": self.base.fingerprint(),
                "distance": self.distance,
                "feature": self.feature_id,
                "at_max": self.at_max,
            })
            .to_string(),
        )
    }

    pub fn volume(&self) -> f64 {
        let r = self.radius();
        let d = self.distance;
        self.base.volume() - PI * (r * d * d + d * d * d / 3.0)
    }

    pub fn area(&self) -> f64 {
        let r = self.radius();
        let d = self.distance;
        let h = self.height();
        let opening = r + d;
        self.base.base.area() - PI * opening * opening - PI * r * r
            + 2.0 * PI * r * (h - d)
            + PI * (2.0 * r + d) * d * 2.0_f64.sqrt()
    }

    pub fn mass_properties(&self) -> MassProperties {
        let r = self.radius();
        let d = self.distance;
        let height = self.height();
        let axis = self.base.hole.positive_axis();
        let (t_low, _, r_low, r_high) = self.cone_range();
        let segment_base = self.axial_point(t_low);
        let cone = cone_mass_properties(segment_base, r_low, r_high, d, axis);
        let cylinder = cylinder_mass_properties(segment_base, r, d, axis);
        let mut removed = subtract_mass(cone, cylinder);
        removed.area = 0.0;
        let base = self.base.mass_properties();
        let mut properties = subtract_mass(base, removed);
        properties.area = self.area();
        let _ = height;
        properties
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.base.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        8
    }

    pub fn edge_count(&self) -> usize {
        15
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let axis = self.base.hole.axis_index();
        if index < 6 {
            let corners = self.base.base.face_corners(index);
            let mut center = [
                0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
            ];
            let mut area = self.base.base.face_areas()[index];
            let mut perimeter = self.base.base.face_perimeters()[index];
            let mut curved = 0.0;
            if self.plate_axis_face(index) {
                let radius = self.face_opening_radius(index).unwrap();
                let circle_area = PI * radius * radius;
                let mut hole_center = self
                    .base
                    .hole
                    .center_on_plane(&self.base.base, index == 2 * axis + 1);
                let rect_area = self.base.base.face_areas()[index];
                area -= circle_area;
                perimeter += 2.0 * PI * radius;
                curved = 2.0 * PI * radius;
                if index == 2 * axis {
                    hole_center = self.base.hole.center_on_plane(&self.base.base, false);
                }
                if area > 0.0 {
                    for coord in 0..3 {
                        center[coord] =
                            (rect_area * center[coord] - circle_area * hole_center[coord]) / area;
                    }
                }
            }
            FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area,
                perimeter,
                curved_perimeter: curved,
                center,
                normal: Some(BoxShape::face_normals()[index]),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            }
        } else if index == 6 {
            let r = self.radius();
            let (t0, t1) = self.wall_range();
            let span = t1 - t0;
            let circle = 2.0 * PI * r;
            FaceInfo {
                surface_type: "CYLINDER",
                type_code: SURFACE_CYLINDER,
                area: circle * span,
                perimeter: 2.0 * circle,
                curved_perimeter: 2.0 * circle,
                center: self.axial_point(0.5 * (t0 + t1)),
                normal: None,
                radius: Some(r),
                bottom_radius: None,
                top_radius: None,
            }
        } else {
            let (_, _, r_low, r_high) = self.cone_range();
            let d = self.distance;
            let slant = (d * d + (r_high - r_low) * (r_high - r_low)).sqrt();
            let (r0, r1) = (r_low, r_high);
            let perimeter = 2.0 * PI * (r0 + r1);
            let (t_low, _, _, _) = self.cone_range();
            let factor = if r0 + r1 > 0.0 {
                (r0 + 2.0 * r1) / (3.0 * (r0 + r1))
            } else {
                0.5
            };
            FaceInfo {
                surface_type: "CONE",
                type_code: SURFACE_CONE,
                area: PI * (r0 + r1) * slant,
                perimeter,
                curved_perimeter: perimeter,
                center: self.axial_point(t_low + d * factor),
                normal: None,
                radius: None,
                bottom_radius: Some(r0),
                top_radius: Some(r1),
            }
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        if index < 12 {
            let (a, b) = self.base.base.edge_endpoints(index);
            EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: distance(a, b),
                center: scale(add(a, b), 0.5),
                radius: None,
            }
        } else {
            let (t, radius) = self.circle_edge_spec(index).unwrap();
            EdgeInfo {
                curve_type: "CIRCLE",
                type_code: CURVE_CIRCLE,
                length: 2.0 * PI * radius,
                center: self.axial_point(t),
                radius: Some(radius),
            }
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 6 {
            Bounds::from_points(
                self.base
                    .base
                    .face_corners(index)
                    .into_iter()
                    .map(|point| rotation.mul_vec(point)),
            )
        } else if index == 6 {
            let (t0, _) = self.wall_range();
            let cylinder = CylinderShape::new(
                self.axial_point(t0),
                self.radius(),
                self.wall_range().1 - t0,
                self.base.hole.positive_axis(),
                &self.feature_id,
            );
            cylinder.rotated_bounds(rotation)
        } else {
            let (t_low, _, r_low, r_high) = self.cone_range();
            let cone = ConeShape::new(
                self.axial_point(t_low),
                r_low,
                r_high,
                self.distance,
                self.base.hole.positive_axis(),
                &self.feature_id,
            );
            cone.rotated_bounds(rotation)
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 12 {
            let (a, b) = self.base.base.edge_endpoints(index);
            Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
        } else {
            let (t, radius) = self.circle_edge_spec(index).unwrap();
            crate::primitives::disk_bounds(
                self.axial_point(t),
                self.base.hole.positive_axis().direction(),
                radius,
                rotation,
            )
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        let (t, radius) = self.circle_edge_spec(index)?;
        Some((self.axial_point(t), radius, self.base.hole.positive_axis()))
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        if index < 12 {
            Some(self.base.base.edge_endpoints(index))
        } else {
            None
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let box_shape = &self.base.base;
        [
            if direction[0] >= 0.0 {
                box_shape.max[0]
            } else {
                box_shape.min[0]
            },
            if direction[1] >= 0.0 {
                box_shape.max[1]
            } else {
                box_shape.min[1]
            },
            if direction[2] >= 0.0 {
                box_shape.max[2]
            } else {
                box_shape.min[2]
            },
        ]
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = self.base.feature_roles();
        roles.push((format!("{}/surface", self.feature_id), 7));
        roles
    }
}

// ---------------------------------------------------------------------------
// Profiled boxes: through-hole patterns and rounded outer vertical edges
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ProfiledHole {
    pub feature_id: String,
    pub center: [f64; 2],
    pub radius: f64,
}

#[derive(Clone, Debug)]
pub enum ProfiledBoxKind {
    HolePattern {
        feature_id: String,
        radius: f64,
        centers: Vec<[f64; 2]>,
    },
    MultiHole {
        holes: Vec<ProfiledHole>,
    },
    Rounded {
        finish_id: String,
        radius: f64,
        hole_feature_id: Option<String>,
        hole_radius: Option<f64>,
        hole_centers: Vec<[f64; 2]>,
    },
    BoxCut {
        cut_feature_id: String,
        hole_feature_id: String,
        hole_radius: f64,
        hole_center: [f64; 2],
        cut_min: [f64; 2],
        cut_max: [f64; 2],
        axis: Axis,
    },
}

/// A box represented exactly as an extrusion of a planar profile: either a
/// rectangular cross-section with a grid of circular through holes, or a
/// rounded-corner outer cross-section (optionally with through holes).
#[derive(Clone, Debug)]
pub struct ProfiledBoxShape {
    pub base: BoxShape,
    pub extrude: ExtrudeShape,
    pub kind: ProfiledBoxKind,
    pub roles: Vec<(String, usize)>,
}

fn circle_hole_loop(center: [f64; 2], radius: f64) -> ProfileLoop {
    let start = [center[0] + radius, center[1]];
    ProfileLoop {
        segments: vec![ProfileSegment::Arc {
            center,
            radius,
            start_angle: 2.0 * PI,
            sweep: -2.0 * PI,
            start,
            end: start,
        }],
    }
}

fn rectangle_outer_loop(width: f64, depth: f64) -> ProfileLoop {
    ProfileLoop {
        segments: vec![
            ProfileSegment::Line {
                start: [0.0, 0.0],
                end: [width, 0.0],
            },
            ProfileSegment::Line {
                start: [width, 0.0],
                end: [width, depth],
            },
            ProfileSegment::Line {
                start: [width, depth],
                end: [0.0, depth],
            },
            ProfileSegment::Line {
                start: [0.0, depth],
                end: [0.0, 0.0],
            },
        ],
    }
}

fn rounded_outer_loop(width: f64, depth: f64, radius: f64) -> ProfileLoop {
    let half_pi = PI * 0.5;
    let segments = vec![
        ProfileSegment::Line {
            start: [radius, 0.0],
            end: [width - radius, 0.0],
        },
        ProfileSegment::Arc {
            center: [width - radius, radius],
            radius,
            start_angle: -half_pi,
            sweep: half_pi,
            start: [width - radius, 0.0],
            end: [width, radius],
        },
        ProfileSegment::Line {
            start: [width, radius],
            end: [width, depth - radius],
        },
        ProfileSegment::Arc {
            center: [width - radius, depth - radius],
            radius,
            start_angle: 0.0,
            sweep: half_pi,
            start: [width, depth - radius],
            end: [width - radius, depth],
        },
        ProfileSegment::Line {
            start: [width - radius, depth],
            end: [radius, depth],
        },
        ProfileSegment::Arc {
            center: [radius, depth - radius],
            radius,
            start_angle: half_pi,
            sweep: half_pi,
            start: [radius, depth],
            end: [0.0, depth - radius],
        },
        ProfileSegment::Line {
            start: [0.0, depth - radius],
            end: [0.0, radius],
        },
        ProfileSegment::Arc {
            center: [radius, radius],
            radius,
            start_angle: PI,
            sweep: half_pi,
            start: [0.0, radius],
            end: [radius, 0.0],
        },
    ];
    ProfileLoop { segments }
}

fn profiled_extrude(
    base: &BoxShape,
    outer: ProfileLoop,
    holes: &[([f64; 2], f64)],
    feature_id: &str,
) -> ExtrudeShape {
    let local_holes = holes
        .iter()
        .map(|(center, radius)| {
            circle_hole_loop(
                [center[0] - base.min[0], center[1] - base.min[1]],
                *radius,
            )
        })
        .collect();
    ExtrudeShape {
        profile: Profile {
            outer,
            holes: local_holes,
        },
        at: [base.min[0], base.min[1], base.min[2]],
        axis: Axis::Z,
        height: base.max[2] - base.min[2],
        start_offset: 0.0,
        feature_id: feature_id.to_owned(),
    }
}

fn base_profiled_roles(
    base: &BoxShape,
    face_for: impl Fn(&str) -> usize,
) -> Vec<(String, usize)> {
    let mut roles = Vec::new();
    for (role, face) in [
        ("x_min", face_for("x_min")),
        ("x_max", face_for("x_max")),
        ("y_min", face_for("y_min")),
        ("y_max", face_for("y_max")),
        ("bottom", 0usize),
        ("top", 1usize),
    ] {
        roles.push((format!("{}/{role}", base.feature_id), face));
    }
    roles.push(("bottom".to_owned(), 0));
    roles.push(("top".to_owned(), 1));
    roles
}

fn box_cut_local_uv(axis: Axis, base: &BoxShape, point: [f64; 3]) -> [f64; 2] {
    match axis {
        Axis::X => [base.max[2] - point[2], point[1] - base.min[1]],
        Axis::Y => [point[0] - base.min[0], base.max[2] - point[2]],
        _ => [point[0] - base.min[0], point[1] - base.min[1]],
    }
}

fn box_cut_extrusion(axis: Axis, base: &BoxShape) -> (Axis, [f64; 3], f64, f64, f64) {
    match axis {
        Axis::X => (
            Axis::X,
            [base.min[0], base.min[1], base.max[2]],
            base.max[0] - base.min[0],
            base.max[2] - base.min[2],
            base.max[1] - base.min[1],
        ),
        Axis::Y => (
            Axis::Y,
            [base.min[0], base.min[1], base.max[2]],
            base.max[1] - base.min[1],
            base.max[0] - base.min[0],
            base.max[2] - base.min[2],
        ),
        _ => (
            Axis::Z,
            [base.min[0], base.min[1], base.min[2]],
            base.max[2] - base.min[2],
            base.max[0] - base.min[0],
            base.max[1] - base.min[1],
        ),
    }
}

fn box_cut_axis_role(axis: usize, positive: bool) -> &'static str {
    match (axis, positive) {
        (0, true) => "x_max",
        (0, false) => "x_min",
        (1, true) => "y_max",
        (1, false) => "y_min",
        (2, true) => "top",
        _ => "bottom",
    }
}

fn box_cut_loop_area(points: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

fn box_cut_merge_collinear(points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    let mut out = points;
    loop {
        if out.len() <= 3 {
            break;
        }
        let mut changed = false;
        let mut index = 0usize;
        while index < out.len() && out.len() > 3 {
            let count = out.len();
            let previous = out[(index + count - 1) % count];
            let current = out[index];
            let next = out[(index + 1) % count];
            let ax = current[0] - previous[0];
            let ay = current[1] - previous[1];
            let bx = next[0] - current[0];
            let by = next[1] - current[1];
            let cross = ax * by - ay * bx;
            let scale = (ax * ax + ay * ay).sqrt() * (bx * bx + by * by).sqrt();
            if scale > 0.0 && cross.abs() <= 1.0e-12 * scale && ax * bx + ay * by >= 0.0 {
                out.remove(index);
                changed = true;
            } else {
                index += 1;
            }
        }
        if !changed {
            break;
        }
    }
    out
}

fn box_cut_profile_loops(
    width: f64,
    depth: f64,
    cut_min: [f64; 2],
    cut_max: [f64; 2],
    hole_center: [f64; 2],
    hole_radius: f64,
    cut_feature_id: &str,
) -> Result<Profile, WorkerError> {
    let eps = 1.0e-9;
    let mut xs = vec![0.0, width];
    let mut ys = vec![0.0, depth];
    for value in [cut_min[0], cut_max[0]] {
        if value > eps && value < width - eps {
            xs.push(value);
        }
    }
    for value in [cut_min[1], cut_max[1]] {
        if value > eps && value < depth - eps {
            ys.push(value);
        }
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup_by(|a, b| (*a - *b).abs() <= eps);
    ys.dedup_by(|a, b| (*a - *b).abs() <= eps);
    let nx = xs.len() - 1;
    let ny = ys.len() - 1;
    let mut occupied = vec![vec![false; ny]; nx];
    for i in 0..nx {
        for j in 0..ny {
            let x = 0.5 * (xs[i] + xs[i + 1]);
            let y = 0.5 * (ys[j] + ys[j + 1]);
            let removed = x > cut_min[0] + eps
                && x < cut_max[0] - eps
                && y > cut_min[1] + eps
                && y < cut_max[1] - eps;
            occupied[i][j] = !removed;
        }
    }
    let mut edges: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for i in 0..nx {
        for j in 0..ny {
            if !occupied[i][j] {
                continue;
            }
            let (x0, x1) = (xs[i], xs[i + 1]);
            let (y0, y1) = (ys[j], ys[j + 1]);
            if j == 0 || !occupied[i][j - 1] {
                edges.push(([x0, y0], [x1, y0]));
            }
            if i + 1 >= nx || !occupied[i + 1][j] {
                edges.push(([x1, y0], [x1, y1]));
            }
            if j + 1 >= ny || !occupied[i][j + 1] {
                edges.push(([x1, y1], [x0, y1]));
            }
            if i == 0 || !occupied[i - 1][j] {
                edges.push(([x0, y1], [x0, y0]));
            }
        }
    }
    if edges.is_empty() {
        return Err(WorkerError::new(
            "BOOLEAN_EMPTY",
            format!("Feature `{cut_feature_id}` box cut produces an empty solid"),
        )
        .feature(cut_feature_id));
    }
    let same = |a: [f64; 2], b: [f64; 2]| {
        (a[0] - b[0]).abs() <= 1.0e-7 && (a[1] - b[1]).abs() <= 1.0e-7
    };
    let mut outer_loops: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut hole_loops: Vec<Vec<[f64; 2]>> = Vec::new();
    while !edges.is_empty() {
        let first = edges.remove(0);
        let mut points = vec![first.0];
        let mut current = first.1;
        loop {
            if same(current, first.0) {
                break;
            }
            points.push(current);
            let Some(position) = edges.iter().position(|edge| same(edge.0, current)) else {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{cut_feature_id}` box cut splits or pinches the holed box cross-section"
                    ),
                )
                .feature(cut_feature_id));
            };
            let edge = edges.remove(position);
            current = edge.1;
        }
        let points = box_cut_merge_collinear(points);
        if points.len() < 3 {
            continue;
        }
        let area = box_cut_loop_area(&points);
        if area > eps {
            outer_loops.push(points);
        } else if area < -eps {
            hole_loops.push(points);
        }
    }
    if outer_loops.len() != 1 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{cut_feature_id}` box cut splits the holed box into multiple solids"
            ),
        )
        .feature(cut_feature_id));
    }
    let outer_points = outer_loops.remove(0);
    let line_loop = |points: &[[f64; 2]]| ProfileLoop {
        segments: points
            .iter()
            .enumerate()
            .map(|(index, start)| ProfileSegment::Line {
                start: *start,
                end: points[(index + 1) % points.len()],
            })
            .collect(),
    };
    let outer = line_loop(&outer_points);
    let mut holes = vec![circle_hole_loop(hole_center, hole_radius)];
    for points in &hole_loops {
        holes.push(line_loop(points));
    }
    Ok(Profile { outer, holes })
}

impl ProfiledBoxShape {
    pub fn multi_hole(
        base: &BoxShape,
        holes: Vec<ProfiledHole>,
    ) -> Result<Self, WorkerError> {
        let width = base.max[0] - base.min[0];
        let depth = base.max[1] - base.min[1];
        if holes.is_empty() {
            return Err(WorkerError::invalid_parameter(
                "at",
                "Feature multi-hole box needs at least one hole",
            ));
        }
        for hole in &holes {
            if !(hole.radius.is_finite() && hole.radius > 0.0) {
                return Err(parameter_error(
                    &hole.feature_id,
                    "diameter",
                    format!(
                        "Feature `{}` hole diameter must be positive and finite",
                        hole.feature_id
                    ),
                ));
            }
            if 2.0 * hole.radius > width.min(depth) + TOL_MM {
                return Err(parameter_error(
                    &hole.feature_id,
                    "diameter",
                    format!(
                        "Feature `{}` hole diameter {} mm exceeds the box cross-section {} x {} mm",
                        hole.feature_id,
                        2.0 * hole.radius,
                        width,
                        depth
                    ),
                ));
            }
            for (index, low, high) in [
                (0usize, base.min[0], base.max[0]),
                (1usize, base.min[1], base.max[1]),
            ] {
                if hole.center[index] - hole.radius < low - 1.0e-9
                    || hole.center[index] + hole.radius > high + 1.0e-9
                {
                    return Err(parameter_error(
                        &hole.feature_id,
                        "at",
                        format!(
                            "Feature `{}` hole at [{}, {}] with diameter {} mm must lie inside the box cross-section",
                            hole.feature_id,
                            hole.center[0],
                            hole.center[1],
                            2.0 * hole.radius
                        ),
                    ));
                }
            }
        }
        for first in 0..holes.len() {
            for second in first + 1..holes.len() {
                let dx = holes[first].center[0] - holes[second].center[0];
                let dy = holes[first].center[1] - holes[second].center[1];
                if (dx * dx + dy * dy).sqrt()
                    < holes[first].radius + holes[second].radius - 1.0e-9
                {
                    return Err(parameter_error(
                        &holes[second].feature_id,
                        "at",
                        format!(
                            "Feature `{}` hole at [{}, {}] overlaps hole `{}`",
                            holes[second].feature_id,
                            holes[second].center[0],
                            holes[second].center[1],
                            holes[first].feature_id
                        ),
                    ));
                }
            }
        }
        let extrude = profiled_extrude(
            base,
            rectangle_outer_loop(width, depth),
            &holes
                .iter()
                .map(|hole| (hole.center, hole.radius))
                .collect::<Vec<_>>(),
            &base.feature_id,
        );
        let mut roles = base_profiled_roles(base, |role| match role {
            "y_min" => 2,
            "x_max" => 3,
            "y_max" => 4,
            _ => 5,
        });
        for (index, hole) in holes.iter().enumerate() {
            roles.push((format!("{}/wall", hole.feature_id), 6 + index));
            roles.push((format!("{}/top", hole.feature_id), 1));
            roles.push((format!("{}/bottom", hole.feature_id), 0));
        }
        Ok(Self {
            base: base.clone(),
            extrude,
            kind: ProfiledBoxKind::MultiHole { holes },
            roles,
        })
    }

    pub fn hole_pattern(
        base: &BoxShape,
        radius: f64,
        centers: Vec<[f64; 2]>,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let width = base.max[0] - base.min[0];
        let depth = base.max[1] - base.min[1];
        if !(radius.is_finite() && radius > 0.0) {
            return Err(parameter_error(
                feature_id,
                "diameter",
                format!("Feature `{feature_id}` (hole_pattern) diameter must be positive and finite"),
            ));
        }
        if 2.0 * radius > width.min(depth) + TOL_MM {
            return Err(parameter_error(
                feature_id,
                "diameter",
                format!(
                    "Feature `{feature_id}` (hole_pattern) diameter {} mm exceeds the box cross-section {} x {} mm",
                    2.0 * radius,
                    width,
                    depth
                ),
            ));
        }
        if centers.is_empty() {
            return Err(parameter_error(
                feature_id,
                "columns",
                format!("Feature `{feature_id}` (hole_pattern) produced no holes"),
            ));
        }
        for center in &centers {
            for (index, low, high) in [
                (0usize, base.min[0], base.max[0]),
                (1usize, base.min[1], base.max[1]),
            ] {
                if center[index] - radius < low - 1.0e-9
                    || center[index] + radius > high + 1.0e-9
                {
                    return Err(parameter_error(
                        feature_id,
                        "at",
                        format!(
                            "Feature `{feature_id}` (hole_pattern) hole at [{}, {}] with diameter {} mm must lie inside the box cross-section",
                            center[0],
                            center[1],
                            2.0 * radius
                        ),
                    ));
                }
            }
        }
        for first in 0..centers.len() {
            for second in first + 1..centers.len() {
                let dx = centers[first][0] - centers[second][0];
                let dy = centers[first][1] - centers[second][1];
                if (dx * dx + dy * dy).sqrt() < 2.0 * radius - 1.0e-9 {
                    return Err(parameter_error(
                        feature_id,
                        "spacing_x",
                        format!(
                            "Feature `{feature_id}` (hole_pattern) holes at [{}, {}] and [{}, {}] overlap",
                            centers[first][0],
                            centers[first][1],
                            centers[second][0],
                            centers[second][1]
                        ),
                    ));
                }
            }
        }
        let extrude = profiled_extrude(
            base,
            rectangle_outer_loop(width, depth),
            &centers.iter().map(|center| (*center, radius)).collect::<Vec<_>>(),
            feature_id,
        );
        let mut roles = base_profiled_roles(base, |role| match role {
            "y_min" => 2,
            "x_max" => 3,
            "y_max" => 4,
            _ => 5,
        });
        for index in 0..centers.len() {
            roles.push((format!("{feature_id}/wall"), 6 + index));
        }
        roles.push((format!("{feature_id}/top"), 1));
        roles.push((format!("{feature_id}/bottom"), 0));
        Ok(Self {
            base: base.clone(),
            extrude,
            kind: ProfiledBoxKind::HolePattern {
                feature_id: feature_id.to_owned(),
                radius,
                centers,
            },
            roles,
        })
    }

    pub fn box_cut(
        base: &BoxShape,
        hole: &HoleSpec,
        tool: &BoxShape,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let axis = hole.positive_axis();
        let (extrude_axis, at, height, width, depth) = box_cut_extrusion(axis, base);
        let hole_center = box_cut_local_uv(axis, base, hole.at);
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for ix in 0..2 {
            for iy in 0..2 {
                for iz in 0..2 {
                    let corner = [
                        if ix == 0 { tool.min[0] } else { tool.max[0] },
                        if iy == 0 { tool.min[1] } else { tool.max[1] },
                        if iz == 0 { tool.min[2] } else { tool.max[2] },
                    ];
                    let uv = box_cut_local_uv(axis, base, corner);
                    for local in 0..2 {
                        min[local] = min[local].min(uv[local]);
                        max[local] = max[local].max(uv[local]);
                    }
                }
            }
        }
        let cut_min = [min[0].clamp(0.0, width), min[1].clamp(0.0, depth)];
        let cut_max = [max[0].clamp(0.0, width), max[1].clamp(0.0, depth)];
        if cut_max[0] - cut_min[0] <= 1.0e-9 || cut_max[1] - cut_min[1] <= 1.0e-9 {
            return Err(WorkerError::new(
                "BOOLEAN_EMPTY",
                format!("Feature `{feature_id}` box cut removes no material"),
            )
            .feature(feature_id));
        }
        let profile = box_cut_profile_loops(
            width,
            depth,
            cut_min,
            cut_max,
            hole_center,
            hole.radius,
            feature_id,
        )?;
        let extrude = ExtrudeShape {
            profile,
            at,
            axis: extrude_axis,
            height,
            start_offset: 0.0,
            feature_id: feature_id.to_owned(),
        };
        let base_feature = base.feature_id.clone();
        let hole_feature = hole.feature_id.clone();
        let mut roles = Vec::new();
        let mut top_faces = Vec::new();
        let mut bottom_faces = Vec::new();
        for index in 0..extrude.face_count() {
            let info = extrude.face_info(index);
            if info.surface_type == "CYLINDER" {
                roles.push((format!("{hole_feature}/wall"), index));
                continue;
            }
            let Some(normal) = info.normal else {
                continue;
            };
            let mut matched = None;
            for world_axis in 0..3 {
                let magnitude = normal[world_axis];
                let others_clear = normal
                    .iter()
                    .enumerate()
                    .all(|(other, value)| other == world_axis || value.abs() <= 1.0e-9);
                if !others_clear || magnitude.abs() <= 1.0 - 1.0e-9 {
                    continue;
                }
                let positive = magnitude > 0.0;
                let plane = if positive {
                    base.max[world_axis]
                } else {
                    base.min[world_axis]
                };
                if (info.center[world_axis] - plane).abs() <= 1.0e-6 {
                    matched = Some(box_cut_axis_role(world_axis, positive));
                }
                break;
            }
            if let Some(role) = matched {
                roles.push((format!("{base_feature}/{role}"), index));
                if role == "top" || role == "bottom" {
                    roles.push((role.to_owned(), index));
                }
                if role == "top" {
                    top_faces.push(index);
                } else if role == "bottom" {
                    bottom_faces.push(index);
                }
            } else {
                roles.push((format!("{feature_id}/surface"), index));
            }
        }
        for index in top_faces {
            roles.push((format!("{hole_feature}/top"), index));
        }
        for index in bottom_faces {
            roles.push((format!("{hole_feature}/bottom"), index));
        }
        Ok(Self {
            base: base.clone(),
            extrude,
            kind: ProfiledBoxKind::BoxCut {
                cut_feature_id: feature_id.to_owned(),
                hole_feature_id: hole_feature,
                hole_radius: hole.radius,
                hole_center,
                cut_min,
                cut_max,
                axis,
            },
            roles,
        })
    }

    pub fn rounded(
        base: &BoxShape,
        holes: Vec<([f64; 2], f64)>,
        hole_feature_id: Option<&str>,
        radius: f64,
        finish_id: &str,
        kind: &str,
    ) -> Result<Self, WorkerError> {
        if !(radius.is_finite() && radius > 0.0) {
            return Err(parameter_error(
                finish_id,
                "radius",
                format!("Feature `{finish_id}` ({kind}) radius must be positive and finite"),
            ));
        }
        let width = base.max[0] - base.min[0];
        let depth = base.max[1] - base.min[1];
        if radius >= width.min(depth) * 0.5 - 1.0e-9 {
            return Err(WorkerError::new(
                "FILLET_RADIUS_TOO_LARGE",
                format!(
                    "Feature `{finish_id}` ({kind}) failed [params: radius={radius}]: radius={radius} mm exceeds half the part bounds cross-section {} x {} mm; no fillet radius was substituted",
                    width, depth
                ),
            )
            .feature(finish_id)
            .with_param("radius"));
        }
        for (center, hole_radius) in &holes {
            if center[0] - hole_radius < base.min[0] - 1.0e-9
                || center[0] + hole_radius > base.max[0] + 1.0e-9
                || center[1] - hole_radius < base.min[1] - 1.0e-9
                || center[1] + hole_radius > base.max[1] + 1.0e-9
            {
                return Err(parameter_error(
                    finish_id,
                    "at",
                    format!("Feature `{finish_id}` ({kind}) hole must lie inside the box cross-section"),
                ));
            }
            let dx = if center[0] < base.min[0] + radius {
                base.min[0] + radius - center[0]
            } else if center[0] > base.max[0] - radius {
                center[0] - (base.max[0] - radius)
            } else {
                0.0
            };
            let dy = if center[1] < base.min[1] + radius {
                base.min[1] + radius - center[1]
            } else if center[1] > base.max[1] - radius {
                center[1] - (base.max[1] - radius)
            } else {
                0.0
            };
            if dx > 0.0 && dy > 0.0 && (dx * dx + dy * dy).sqrt() + hole_radius > radius + 1.0e-9 {
                return Err(parameter_error(
                    finish_id,
                    "radius",
                    format!(
                        "Feature `{finish_id}` ({kind}) hole at [{}, {}] does not fit inside the rounded corner radius={radius} mm",
                        center[0], center[1]
                    ),
                ));
            }
        }
        let extrude = profiled_extrude(
            base,
            rounded_outer_loop(width, depth, radius),
            &holes,
            finish_id,
        );
        let mut roles = base_profiled_roles(base, |role| match role {
            "y_min" => 2,
            "x_max" => 4,
            "y_max" => 6,
            _ => 8,
        });
        for face in [3usize, 5, 7, 9] {
            roles.push((format!("{finish_id}/surface"), face));
        }
        if let Some(hole_id) = hole_feature_id.filter(|_| !holes.is_empty()) {
            for index in 0..holes.len() {
                roles.push((format!("{hole_id}/wall"), 10 + index));
            }
            roles.push((format!("{hole_id}/top"), 1));
            roles.push((format!("{hole_id}/bottom"), 0));
        }
        Ok(Self {
            base: base.clone(),
            extrude,
            kind: ProfiledBoxKind::Rounded {
                finish_id: finish_id.to_owned(),
                radius,
                hole_feature_id: hole_feature_id.map(str::to_owned),
                hole_radius: holes.first().map(|(_, hole_radius)| *hole_radius),
                hole_centers: holes.iter().map(|(center, _)| *center).collect(),
            },
            roles,
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.base.feature_id
    }

    pub fn fingerprint(&self) -> String {
        let detail = match &self.kind {
            ProfiledBoxKind::HolePattern {
                feature_id,
                radius,
                centers,
            } => json!({
                "kind": "hole_pattern",
                "feature": feature_id,
                "radius": radius,
                "centers": centers,
            }),
            ProfiledBoxKind::MultiHole { holes } => json!({
                "kind": "multi_hole",
                "holes": holes
                    .iter()
                    .map(|hole| json!({
                        "feature": hole.feature_id,
                        "center": hole.center,
                        "radius": hole.radius,
                    }))
                    .collect::<Vec<_>>(),
            }),
            ProfiledBoxKind::Rounded {
                finish_id,
                radius,
                hole_feature_id,
                hole_radius,
                hole_centers,
            } => json!({
                "kind": "rounded_box",
                "finish": finish_id,
                "radius": radius,
                "hole_feature": hole_feature_id,
                "hole_radius": hole_radius,
                "hole_centers": hole_centers,
            }),
            ProfiledBoxKind::BoxCut {
                cut_feature_id,
                hole_feature_id,
                hole_radius,
                hole_center,
                cut_min,
                cut_max,
                axis,
            } => json!({
                "kind": "box_cut",
                "cut": cut_feature_id,
                "hole_feature": hole_feature_id,
                "hole_radius": hole_radius,
                "hole_center": hole_center,
                "cut_min": cut_min,
                "cut_max": cut_max,
                "axis": axis.as_str(),
            }),
        };
        crate::geometry::sha256_hex_str(
            &json!({
                "kind": "profiled_box",
                "base": self.base.fingerprint(),
                "extrude": self.extrude.fingerprint(),
                "detail": detail,
            })
            .to_string(),
        )
    }

    pub fn volume(&self) -> f64 {
        self.extrude.volume()
    }

    pub fn area(&self) -> f64 {
        self.extrude.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.extrude.mass_properties()
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.extrude.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.extrude.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.extrude.edge_geometries().len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.extrude.face_info(index)
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.extrude.edge_info(index)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.face_rotated_bounds(index, rotation)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.edge_rotated_bounds(index, rotation)
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Arc { center, radius, .. } => {
                let axis = match &self.kind {
                    ProfiledBoxKind::BoxCut { axis, .. } => *axis,
                    _ => Axis::Z,
                };
                Some((*center, *radius, axis))
            }
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.extrude.edge_geometries().get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.extrude.supports_local(direction)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        self.roles.clone()
    }
}

fn outer_vertical_fillet_radius(
    shape: &Shape,
    selected: &[SelectedEdge],
    base_value: f64,
    feature_id: &str,
) -> Result<f64, WorkerError> {
    if selected.len() != 4
        || !selected
            .iter()
            .all(|edge| shape.edge_matches_keyword(edge.index, "outer_vertical"))
    {
        return Err(unsupported_finish(
            feature_id,
            "fillet",
            shape,
            "the fillet on a box must select all four outer vertical edges",
        ));
    }
    let mut radius: Option<f64> = None;
    for edge in selected {
        let value = edge.override_value.unwrap_or(base_value);
        if let Some(existing) = radius {
            if (existing - value).abs() > TOL_MM {
                return Err(parameter_error(
                    feature_id,
                    "radius",
                    "fillet radii on the outer vertical edges must agree",
                ));
            }
        } else {
            radius = Some(value);
        }
    }
    Ok(radius.unwrap_or(base_value))
}

// ---------------------------------------------------------------------------
// Concave fillet of an extruded profile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FilletedExtrudeShape {
    pub extrude: ExtrudeShape,
    pub finish_id: String,
    pub radius: f64,
    pub surface_face: usize,
}

fn normalize2(v: [f64; 2]) -> [f64; 2] {
    let length = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if length <= 0.0 {
        [0.0, 0.0]
    } else {
        [v[0] / length, v[1] / length]
    }
}

fn wrap_angle(angle: f64) -> f64 {
    let two_pi = 2.0 * PI;
    let mut value = angle % two_pi;
    if value <= -PI {
        value += two_pi;
    } else if value > PI {
        value -= two_pi;
    }
    value
}

impl FilletedExtrudeShape {
    pub fn new(
        base: &ExtrudeShape,
        edge_index: usize,
        radius: f64,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if !(radius.is_finite() && radius > 0.0) {
            return Err(parameter_error(
                feature_id,
                "radius",
                format!("Feature `{feature_id}` (fillet) radius must be positive and finite"),
            ));
        }
        let incidence = extrude_edge_incidence(base);
        let faces = incidence.get(edge_index).cloned().unwrap_or_default();
        if faces.len() != 2 || faces.iter().any(|face| *face < 2) {
            return Err(unsupported_finish(
                feature_id,
                "fillet",
                &Shape::Extrude(base.clone()),
                "selected edge must join two planar profile side faces",
            ));
        }
        let offset = 0usize; // outer loop faces start at 2 and segments start at 0
        let incoming = faces[0].saturating_sub(2);
        let outgoing = faces[1].saturating_sub(2);
        if incoming + 1 != outgoing {
            return Err(unsupported_finish(
                feature_id,
                "fillet",
                &Shape::Extrude(base.clone()),
                "only a single concave corner between consecutive outer segments is supported",
            ));
        }
        let segments = &base.profile.outer.segments;
        if outgoing >= segments.len() {
            return Err(unsupported_finish(
                feature_id,
                "fillet",
                &Shape::Extrude(base.clone()),
                "selected edge lies on an inner profile loop",
            ));
        }
        let (previous_start, corner, previous_end) =
            match (&segments[incoming], &segments[outgoing]) {
                (
                    ProfileSegment::Line {
                        start: p_start,
                        end: p_end,
                    },
                    ProfileSegment::Line {
                        start: n_start,
                        end: n_end,
                    },
                ) => (*p_start, *p_end, (*n_start, *n_end)),
                _ => {
                    return Err(unsupported_finish(
                        feature_id,
                        "fillet",
                        &Shape::Extrude(base.clone()),
                        "selected edge must lie between two straight profile segments",
                    ));
                }
            };
        let (next_start, next_end) = previous_end;
        if (corner[0] - next_start[0]).abs() > 1.0e-9 || (corner[1] - next_start[1]).abs() > 1.0e-9
        {
            return Err(WorkerError::simple(
                "Profile corner endpoints are discontinuous",
            ));
        }
        let incoming_len = distance(
            [previous_start[0], previous_start[1], 0.0],
            [corner[0], corner[1], 0.0],
        );
        let outgoing_len = distance([corner[0], corner[1], 0.0], [next_end[0], next_end[1], 0.0]);
        if radius > incoming_len - TOL_MM || radius > outgoing_len - TOL_MM {
            return Err(WorkerError::new(
                "FILLET_RADIUS_TOO_LARGE",
                format!(
                    "Feature `{feature_id}` (fillet) radius={radius} mm exceeds the adjacent profile segment length"
                ),
            )
            .feature(feature_id)
            .with_param("radius"));
        }
        let u_in = normalize2([corner[0] - previous_start[0], corner[1] - previous_start[1]]);
        let u_out = normalize2([next_end[0] - corner[0], next_end[1] - corner[1]]);
        let turn = u_in[0] * u_out[1] - u_in[1] * u_out[0];
        if dot([u_in[0], u_in[1], 0.0], [u_out[0], u_out[1], 0.0]).abs() > 1.0e-7 {
            return Err(unsupported_finish(
                feature_id,
                "fillet",
                &Shape::Extrude(base.clone()),
                "concave fillet currently requires a right-angle profile corner",
            ));
        }
        if turn >= -1.0e-9 {
            return Err(unsupported_finish(
                feature_id,
                "fillet",
                &Shape::Extrude(base.clone()),
                "selected edge is convex; the candidate kernel currently fillets concave profile corners",
            ));
        }
        let before = [corner[0] - u_in[0] * radius, corner[1] - u_in[1] * radius];
        let after = [corner[0] + u_out[0] * radius, corner[1] + u_out[1] * radius];
        let center = [before[0] + u_out[0] * radius, before[1] + u_out[1] * radius];
        let start_angle = (before[1] - center[1]).atan2(before[0] - center[0]);
        let end_angle = (after[1] - center[1]).atan2(after[0] - center[0]);
        let sweep = wrap_angle(end_angle - start_angle);
        let mut new_segments = segments.clone();
        new_segments[incoming] = ProfileSegment::Line {
            start: previous_start,
            end: before,
        };
        new_segments[outgoing] = ProfileSegment::Line {
            start: after,
            end: next_end,
        };
        new_segments.insert(
            outgoing,
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start: before,
                end: after,
            },
        );
        let profile = Profile {
            outer: ProfileLoop {
                segments: new_segments,
            },
            holes: base.profile.holes.clone(),
        };
        let extrude = ExtrudeShape {
            profile,
            at: base.at,
            axis: base.axis,
            height: base.height,
            start_offset: base.start_offset,
            feature_id: base.feature_id.clone(),
        };
        let surface_face = 2 + offset + incoming + 1;
        Ok(Self {
            extrude,
            finish_id: feature_id.to_owned(),
            radius,
            surface_face,
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.extrude.feature_id
    }

    pub fn fingerprint(&self) -> String {
        crate::geometry::sha256_hex_str(
            &json!({
                "kind": "filleted_extrude",
                "base": self.extrude.fingerprint(),
                "radius": self.radius,
                "feature": self.finish_id,
                "surface_face": self.surface_face,
            })
            .to_string(),
        )
    }

    pub fn volume(&self) -> f64 {
        self.extrude.volume()
    }

    pub fn area(&self) -> f64 {
        self.extrude.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.extrude.mass_properties()
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.extrude.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.extrude.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.extrude.edge_geometries().len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.extrude.face_info(index)
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.extrude.edge_info(index)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.face_rotated_bounds(index, rotation)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.edge_rotated_bounds(index, rotation)
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Arc { center, radius, .. } => {
                let (_, _, d) = self.extrude.frame();
                let axis = match d {
                    [x, _, _] if x.abs() > 0.5 => {
                        if x > 0.0 {
                            Axis::X
                        } else {
                            Axis::NegX
                        }
                    }
                    [_, y, _] if y.abs() > 0.5 => {
                        if y > 0.0 {
                            Axis::Y
                        } else {
                            Axis::NegY
                        }
                    }
                    _ => Axis::Z,
                };
                Some((*center, *radius, axis))
            }
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.extrude.edge_geometries().get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.extrude.supports_local(direction)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = self.extrude.feature_roles();
        roles.push((format!("{}/surface", self.finish_id), self.surface_face));
        roles
    }
}
