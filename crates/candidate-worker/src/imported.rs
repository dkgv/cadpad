//! Generic imported STEP geometry.
//!
//! Metadata-free external STEP assets are decoded by the pure-Rust STEP stack
//! and published as an exact boundary triangulation: every STEP face becomes a
//! candidate face with its exact tessellated area and sampled loop perimeter,
//! every STEP edge becomes a candidate edge polyline, and mass properties are
//! integrated exactly over the closed triangle boundary. The geometry
//! fingerprint is keyed by the source asset digest and the decoded boundary so
//! it stays stable across rebuilds and cache loss.

use crate::geometry::{
    Bounds, MassProperties, Mat3, add, cross, distance, dot, scale, sha256_hex_str, sub,
};
use crate::primitives::{
    CURVE_CIRCLE, CURVE_LINE, EdgeInfo, FaceInfo, SURFACE_CONE, SURFACE_CYLINDER, SURFACE_PLANE,
    SURFACE_SPHERE, SURFACE_TORUS,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SURFACE_BSPLINE_CODE: u32 = 6;
const CURVE_OTHER_CODE: u32 = 2;

#[derive(Clone, Debug)]
pub struct ImportedFace {
    pub surface_type: &'static str,
    pub type_code: u32,
    pub triangles: Vec<[[f64; 3]; 3]>,
    pub normal: Option<[f64; 3]>,
    pub radius: Option<f64>,
    pub bottom_radius: Option<f64>,
    pub top_radius: Option<f64>,
    pub area: f64,
    pub perimeter: f64,
    pub curved_perimeter: f64,
    pub center: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct ImportedEdge {
    pub points: Vec<[f64; 3]>,
    pub curve_type: &'static str,
    pub type_code: u32,
    pub length: f64,
    pub center: [f64; 3],
    pub radius: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ImportedFaceSpec {
    pub surface_type: &'static str,
    pub triangles: Vec<[[f64; 3]; 3]>,
    pub perimeter: f64,
    pub curved_perimeter: f64,
    pub radius: Option<f64>,
    pub bottom_radius: Option<f64>,
    pub top_radius: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ImportedEdgeSpec {
    pub points: Vec<[f64; 3]>,
    pub curve_type: &'static str,
    pub radius: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ImportedShape {
    pub feature_id: String,
    pub asset_sha256: String,
    pub faces: Vec<ImportedFace>,
    pub edges: Vec<ImportedEdge>,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub volume: f64,
    pub area: f64,
    pub centroid: [f64; 3],
    pub inertia: [[f64; 3]; 3],
    pub fingerprint: String,
}

fn clean(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn clean_point(point: [f64; 3]) -> [f64; 3] {
    [clean(point[0]), clean(point[1]), clean(point[2])]
}

fn finite_point(point: [f64; 3]) -> bool {
    point.iter().all(|value| value.is_finite())
}

fn surface_code(name: &str) -> Result<u32, String> {
    match name {
        "PLANE" => Ok(SURFACE_PLANE),
        "CYLINDER" => Ok(SURFACE_CYLINDER),
        "CONE" => Ok(SURFACE_CONE),
        "SPHERE" => Ok(SURFACE_SPHERE),
        "TORUS" => Ok(SURFACE_TORUS),
        "BSPLINE" => Ok(SURFACE_BSPLINE_CODE),
        other => Err(format!("unknown imported face surface `{other}`")),
    }
}

fn curve_code(name: &str) -> Result<u32, String> {
    match name {
        "LINE" => Ok(CURVE_LINE),
        "CIRCLE" | "ELLIPSE" => Ok(CURVE_CIRCLE),
        "POLYLINE" | "BSPLINE" => Ok(CURVE_OTHER_CODE),
        other => Err(format!("unknown imported edge curve `{other}`")),
    }
}

fn triangle_area(triangle: [[f64; 3]; 3]) -> f64 {
    let ab = sub(triangle[1], triangle[0]);
    let ac = sub(triangle[2], triangle[0]);
    let normal = cross(ab, ac);
    0.5 * dot(normal, normal).sqrt()
}

fn triangle_normal(triangle: [[f64; 3]; 3]) -> Option<[f64; 3]> {
    let ab = sub(triangle[1], triangle[0]);
    let ac = sub(triangle[2], triangle[0]);
    let normal = cross(ab, ac);
    let length = dot(normal, normal).sqrt();
    if !length.is_finite() || length <= 1.0e-18 {
        None
    } else {
        Some(scale(normal, 1.0 / length))
    }
}

fn canonical_payload(
    asset_sha256: &str,
    faces: &[ImportedFace],
    edges: &[ImportedEdge],
) -> Value {
    json!({
        "asset_sha256": asset_sha256,
        "faces": faces
            .iter()
            .map(|face| json!({
                "surface": face.surface_type,
                "triangles": face.triangles,
                "perimeter": face.perimeter,
                "curved_perimeter": face.curved_perimeter,
                "radius": face.radius,
                "bottom_radius": face.bottom_radius,
                "top_radius": face.top_radius,
            }))
            .collect::<Vec<_>>(),
        "edges": edges
            .iter()
            .map(|edge| json!({
                "points": edge.points,
                "curve_type": edge.curve_type,
                "radius": edge.radius,
            }))
            .collect::<Vec<_>>(),
    })
}

fn compute_mass(
    faces: &[ImportedFace],
    reference: [f64; 3],
) -> (f64, [f64; 3], [[f64; 3]; 3]) {
    let mut volume = 0.0f64;
    let mut moment = [0.0f64; 3];
    let mut second = [[0.0f64; 3]; 3];
    for face in faces {
        for triangle in &face.triangles {
            let a = sub(triangle[0], reference);
            let b = sub(triangle[1], reference);
            let c = sub(triangle[2], reference);
            let signed = dot(a, cross(b, c)) / 6.0;
            if !signed.is_finite() {
                continue;
            }
            volume += signed;
            let sum = add(add(a, b), c);
            for index in 0..3 {
                moment[index] += signed * sum[index] / 4.0;
            }
            let points = [a, b, c];
            for i in 0..3 {
                for j in 0..3 {
                    let mut term = 0.0;
                    for point in &points {
                        term += point[i] * point[j];
                    }
                    term += sum[i] * sum[j];
                    second[i][j] += signed * term / 20.0;
                }
            }
        }
    }
    let centroid_local = if volume.abs() > 1.0e-15 {
        [moment[0] / volume, moment[1] / volume, moment[2] / volume]
    } else {
        [0.0; 3]
    };
    let trace = second[0][0] + second[1][1] + second[2][2];
    let mut inertia = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let about_reference = if i == j {
                trace - second[i][j]
            } else {
                -second[i][j]
            };
            let shift_term = if i == j {
                dot(centroid_local, centroid_local) - centroid_local[i] * centroid_local[j]
            } else {
                -centroid_local[i] * centroid_local[j]
            };
            inertia[i][j] = about_reference - volume * shift_term;
        }
    }
    let centroid = add(centroid_local, reference);
    (volume, centroid, inertia)
}

impl ImportedShape {
    pub fn from_spec(
        feature_id: &str,
        asset_sha256: &str,
        raw_faces: Vec<ImportedFaceSpec>,
        raw_edges: Vec<ImportedEdgeSpec>,
    ) -> Result<Self, String> {
        if raw_faces.is_empty() {
            return Err("imported STEP solid has no faces".to_owned());
        }
        let mut faces = Vec::with_capacity(raw_faces.len());
        for raw in raw_faces {
            let type_code = surface_code(raw.surface_type)?;
            if raw.triangles.is_empty() {
                return Err("imported STEP face has no triangles".to_owned());
            }
            let mut triangles = Vec::with_capacity(raw.triangles.len());
            for triangle in raw.triangles {
                let cleaned = [
                    clean_point(triangle[0]),
                    clean_point(triangle[1]),
                    clean_point(triangle[2]),
                ];
                if cleaned.iter().any(|point| !finite_point(*point)) {
                    return Err("imported STEP face has non-finite coordinates".to_owned());
                }
                if triangle_normal(cleaned).is_some() {
                    triangles.push(cleaned);
                }
            }
            if triangles.is_empty() {
                return Err("imported STEP face has only degenerate triangles".to_owned());
            }
            if !raw.perimeter.is_finite()
                || raw.perimeter < 0.0
                || !raw.curved_perimeter.is_finite()
                || raw.curved_perimeter < 0.0
            {
                return Err("imported STEP face has invalid perimeters".to_owned());
            }
            faces.push(ImportedFace {
                surface_type: raw.surface_type,
                type_code,
                triangles,
                normal: None,
                radius: raw.radius.filter(|value| value.is_finite() && *value > 0.0),
                bottom_radius: raw
                    .bottom_radius
                    .filter(|value| value.is_finite() && *value > 0.0),
                top_radius: raw
                    .top_radius
                    .filter(|value| value.is_finite() && *value > 0.0),
                area: 0.0,
                perimeter: raw.perimeter,
                curved_perimeter: raw.curved_perimeter,
                center: [0.0; 3],
            });
        }
        let mut edges = Vec::with_capacity(raw_edges.len());
        for raw in raw_edges {
            let type_code = curve_code(raw.curve_type)?;
            let mut points = Vec::with_capacity(raw.points.len());
            for point in raw.points {
                let cleaned = clean_point(point);
                if !finite_point(cleaned) {
                    return Err("imported STEP edge has non-finite coordinates".to_owned());
                }
                if points
                    .last()
                    .is_none_or(|last: &[f64; 3]| distance(*last, cleaned) > 1.0e-12)
                {
                    points.push(cleaned);
                }
            }
            if points.len() < 2 {
                return Err("imported STEP edge has fewer than two points".to_owned());
            }
            edges.push(ImportedEdge {
                points,
                curve_type: raw.curve_type,
                type_code,
                length: 0.0,
                center: [0.0; 3],
                radius: raw.radius.filter(|value| value.is_finite() && *value > 0.0),
            });
        }

        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        let mut sum = [0.0f64; 3];
        let mut count = 0usize;
        for face in &faces {
            for triangle in &face.triangles {
                for point in triangle {
                    for axis in 0..3 {
                        min[axis] = min[axis].min(point[axis]);
                        max[axis] = max[axis].max(point[axis]);
                    }
                    sum = add(sum, *point);
                    count += 1;
                }
            }
        }
        if count == 0 {
            return Err("imported STEP solid has no vertices".to_owned());
        }
        let reference = scale(sum, 1.0 / count as f64);
        let (mut volume, _centroid, _inertia) = compute_mass(&faces, reference);
        if volume < 0.0 {
            for face in &mut faces {
                for triangle in &mut face.triangles {
                    triangle.swap(1, 2);
                }
            }
            let (flipped, _, _) = compute_mass(&faces, reference);
            volume = flipped;
        }
        if !volume.is_finite() || volume <= 1.0e-12 {
            return Err(format!(
                "imported STEP solid has non-positive volume {volume}"
            ));
        }

        let mut total_area = 0.0;
        for face in &mut faces {
            let mut area = 0.0;
            let mut center = [0.0f64; 3];
            let mut vector_area = [0.0f64; 3];
            for triangle in &face.triangles {
                let triangle_area = triangle_area(*triangle);
                if triangle_area <= 0.0 {
                    continue;
                }
                area += triangle_area;
                let centroid = scale(
                    add(add(triangle[0], triangle[1]), triangle[2]),
                    1.0 / 3.0,
                );
                center = add(center, scale(centroid, triangle_area));
                vector_area = add(
                    vector_area,
                    scale(cross(sub(triangle[1], triangle[0]), sub(triangle[2], triangle[0])), 0.5),
                );
            }
            face.area = area;
            total_area += area;
            face.center = if area > 0.0 {
                scale(center, 1.0 / area)
            } else {
                face.triangles[0][0]
            };
            face.normal = if face.surface_type == "PLANE" {
                let length = dot(vector_area, vector_area).sqrt();
                if length.is_finite() && length > 1.0e-18 {
                    Some(scale(vector_area, 1.0 / length))
                } else {
                    face.triangles
                        .iter()
                        .find_map(|triangle| triangle_normal(*triangle))
                }
            } else {
                None
            };
        }
        if !total_area.is_finite() || total_area <= 0.0 {
            return Err("imported STEP solid has zero surface area".to_owned());
        }

        let (volume, centroid, inertia) = compute_mass(&faces, reference);
        for edge in &mut edges {
            let mut length = 0.0;
            for pair in edge.points.windows(2) {
                length += distance(pair[0], pair[1]);
            }
            edge.length = length;
            edge.center = scale(
                add(edge.points[0], *edge.points.last().unwrap()),
                0.5,
            );
            for point in &edge.points {
                for axis in 0..3 {
                    min[axis] = min[axis].min(point[axis]);
                    max[axis] = max[axis].max(point[axis]);
                }
            }
        }
        let fingerprint = sha256_hex_str(&canonical_payload(asset_sha256, &faces, &edges).to_string());
        Ok(Self {
            feature_id: feature_id.to_owned(),
            asset_sha256: asset_sha256.to_owned(),
            faces,
            edges,
            min,
            max,
            volume,
            area: total_area,
            centroid,
            inertia,
            fingerprint,
        })
    }

    fn canonical_payload(&self) -> Value {
        canonical_payload(&self.asset_sha256, &self.faces, &self.edges)
    }

    pub fn descriptor_json(&self) -> Value {
        let mut value = self.canonical_payload();
        if let Some(object) = value.as_object_mut() {
            object.insert("kind".into(), json!("imported_step"));
            object.insert("feature_id".into(), json!(self.feature_id));
        }
        value
    }

    pub fn from_descriptor(value: &Value) -> Result<Self, String> {
        let feature_id = value
            .get("feature_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "imported_step missing feature_id".to_owned())?;
        let asset_sha256 = value
            .get("asset_sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| "imported_step missing asset_sha256".to_owned())?;
        let face_values = value
            .get("faces")
            .and_then(Value::as_array)
            .ok_or_else(|| "imported_step missing faces".to_owned())?;
        let mut faces = Vec::with_capacity(face_values.len());
        for face in face_values {
            let surface = face
                .get("surface")
                .and_then(Value::as_str)
                .ok_or_else(|| "imported_step face missing surface".to_owned())?;
            let surface_type = match surface {
                "PLANE" => "PLANE",
                "CYLINDER" => "CYLINDER",
                "CONE" => "CONE",
                "SPHERE" => "SPHERE",
                "TORUS" => "TORUS",
                "BSPLINE" => "BSPLINE",
                other => return Err(format!("unknown imported face surface `{other}`")),
            };
            let triangles = face
                .get("triangles")
                .and_then(Value::as_array)
                .ok_or_else(|| "imported_step face missing triangles".to_owned())?
                .iter()
                .map(|triangle| {
                    let corners = triangle
                        .as_array()
                        .filter(|corners| corners.len() == 3)
                        .ok_or_else(|| "imported_step triangle must have 3 corners".to_owned())?;
                    let mut out = [[0.0; 3]; 3];
                    for (index, corner) in corners.iter().enumerate() {
                        out[index] = parse_point(corner)?;
                    }
                    Ok(out)
                })
                .collect::<Result<Vec<_>, String>>()?;
            faces.push(ImportedFaceSpec {
                surface_type,
                triangles,
                perimeter: parse_optional_number(face, "perimeter")?.unwrap_or(0.0),
                curved_perimeter: parse_optional_number(face, "curved_perimeter")?.unwrap_or(0.0),
                radius: parse_optional_number(face, "radius")?,
                bottom_radius: parse_optional_number(face, "bottom_radius")?,
                top_radius: parse_optional_number(face, "top_radius")?,
            });
        }
        let edge_values = value
            .get("edges")
            .and_then(Value::as_array)
            .ok_or_else(|| "imported_step missing edges".to_owned())?;
        let mut edges = Vec::with_capacity(edge_values.len());
        for edge in edge_values {
            let curve = edge
                .get("curve_type")
                .and_then(Value::as_str)
                .ok_or_else(|| "imported_step edge missing curve_type".to_owned())?;
            let curve_type = match curve {
                "LINE" => "LINE",
                "CIRCLE" => "CIRCLE",
                "ELLIPSE" => "ELLIPSE",
                "POLYLINE" => "POLYLINE",
                "BSPLINE" => "BSPLINE",
                other => return Err(format!("unknown imported edge curve `{other}`")),
            };
            let points = edge
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| "imported_step edge missing points".to_owned())?
                .iter()
                .map(parse_point)
                .collect::<Result<Vec<_>, String>>()?;
            edges.push(ImportedEdgeSpec {
                points,
                curve_type,
                radius: parse_optional_number(edge, "radius")?,
            });
        }
        Self::from_spec(feature_id, asset_sha256, faces, edges)
    }

    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn area(&self) -> f64 {
        self.area
    }

    pub fn mass_properties(&self) -> MassProperties {
        MassProperties {
            volume: self.volume,
            area: self.area,
            centroid: self.centroid,
            inertia: self.inertia,
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let corners = [
            [self.min[0], self.min[1], self.min[2]],
            [self.min[0], self.min[1], self.max[2]],
            [self.min[0], self.max[1], self.min[2]],
            [self.min[0], self.max[1], self.max[2]],
            [self.max[0], self.min[1], self.min[2]],
            [self.max[0], self.min[1], self.max[2]],
            [self.max[0], self.max[1], self.min[2]],
            [self.max[0], self.max[1], self.max[2]],
        ];
        Bounds::from_points(corners.into_iter().map(|point| rotation.mul_vec(point)))
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let face = &self.faces[index];
        FaceInfo {
            surface_type: face.surface_type,
            type_code: face.type_code,
            area: face.area,
            perimeter: face.perimeter,
            curved_perimeter: face.curved_perimeter,
            center: face.center,
            normal: face.normal,
            radius: face.radius,
            bottom_radius: face.bottom_radius,
            top_radius: face.top_radius,
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let edge = &self.edges[index];
        EdgeInfo {
            curve_type: edge.curve_type,
            type_code: edge.type_code,
            length: edge.length,
            center: edge.center,
            radius: edge.radius,
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let face = &self.faces[index];
        Bounds::from_points(
            face.triangles
                .iter()
                .flat_map(|triangle| triangle.iter().copied())
                .map(|point| rotation.mul_vec(point)),
        )
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let edge = &self.edges[index];
        Bounds::from_points(
            edge.points
                .iter()
                .copied()
                .map(|point| rotation.mul_vec(point)),
        )
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let mut best = self.min;
        let mut best_value = dot(direction, best);
        for face in &self.faces {
            for triangle in &face.triangles {
                for point in triangle {
                    let value = dot(direction, *point);
                    if value > best_value {
                        best_value = value;
                        best = *point;
                    }
                }
            }
        }
        best
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        let edge = self.edges.get(index)?;
        if edge.curve_type == "LINE" {
            let first = *edge.points.first()?;
            let last = *edge.points.last()?;
            Some((first, last))
        } else {
            None
        }
    }
}

fn parse_point(value: &Value) -> Result<[f64; 3], String> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 3)
        .ok_or_else(|| "imported_step point must have 3 coordinates".to_owned())?;
    let mut out = [0.0; 3];
    for (index, item) in items.iter().enumerate() {
        out[index] = item
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| "imported_step coordinate must be finite".to_owned())?;
    }
    Ok(out)
}

fn parse_optional_number(value: &Value, key: &str) -> Result<Option<f64>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(item) => item
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| format!("imported_step `{key}` must be finite")),
    }
}

// ---------------------------------------------------------------------------
// Conversion from the pure-Rust STEP topology stack
// ---------------------------------------------------------------------------

use cadpad_core::native::step_geometry::{Curve, Surface};
use cadpad_core::native::step_topology::{LoopKind, Topology};

fn curve_info(curve: &Curve) -> (&'static str, u32, bool, Option<f64>) {
    match curve {
        Curve::Line(_) => ("LINE", CURVE_LINE, true, None),
        Curve::Circle(circle) => ("CIRCLE", CURVE_CIRCLE, false, Some(circle.radius)),
        Curve::Ellipse(ellipse) => (
            "ELLIPSE",
            CURVE_CIRCLE,
            false,
            Some(ellipse.semi_axis_1.max(ellipse.semi_axis_2)),
        ),
        Curve::Polyline(_) => ("POLYLINE", CURVE_OTHER_CODE, false, None),
        Curve::TrimmedCurve(trimmed) => curve_info(&trimmed.basis),
        Curve::BSplineCurve(_) => ("BSPLINE", CURVE_OTHER_CODE, false, None),
        Curve::SurfaceCurve(surface) => curve_info(&surface.curve_3d),
        Curve::SeamCurve(seam) => curve_info(&seam.curve_3d),
        Curve::Pcurve(_) => ("BSPLINE", CURVE_OTHER_CODE, false, None),
    }
}

fn surface_info(surface: &Surface) -> (&'static str, Option<f64>, Option<f64>, Option<f64>) {
    match surface {
        Surface::Plane(_) => ("PLANE", None, None, None),
        Surface::Cylinder(cylinder) => ("CYLINDER", Some(cylinder.radius), None, None),
        Surface::Cone(cone) => ("CONE", None, Some(cone.radius), None),
        Surface::Sphere(sphere) => ("SPHERE", Some(sphere.radius), None, None),
        Surface::Torus(torus) => ("TORUS", Some(torus.major_radius), None, None),
        _ => ("BSPLINE", None, None, None),
    }
}

fn loop_is_curved(topology: &Topology, loop_id: usize) -> bool {
    let Some(loop_record) = topology.loops.get(loop_id) else {
        return false;
    };
    match loop_record.kind {
        LoopKind::Edge => loop_record.edges.iter().any(|oriented| {
            topology
                .edges
                .get(oriented.edge)
                .is_some_and(|edge| !curve_info(&edge.curve).2)
        }),
        LoopKind::Poly | LoopKind::Vertex => false,
    }
}

fn loop_length(topology: &Topology, loop_id: usize) -> f64 {
    let points = topology.loop_points(loop_id);
    if points.len() < 2 {
        return 0.0;
    }
    let mut length = 0.0;
    for index in 0..points.len() {
        length += distance(points[index], points[(index + 1) % points.len()]);
    }
    length
}

pub fn imported_shape_from_topology(
    topology: &Topology,
    solid_index: usize,
    feature_id: &str,
    asset_sha256: &str,
) -> Result<ImportedShape, String> {
    let solid = topology
        .solids
        .get(solid_index)
        .ok_or_else(|| format!("STEP solid index {solid_index} is out of range"))?;
    let mut face_specs = Vec::new();
    let mut referenced_edges = Vec::new();
    let mut seen_edges = BTreeSet::new();
    let mut all_triangles = Vec::new();
    for shell_id in solid.shell_ids() {
        let shell = topology
            .shells
            .get(shell_id)
            .ok_or_else(|| format!("STEP shell index {shell_id} is out of range"))?;
        for &face_id in &shell.faces {
            let face = topology
                .faces
                .get(face_id)
                .ok_or_else(|| format!("STEP face index {face_id} is out of range"))?;
            let mut triangles = topology.triangulate_face(face_id);
            if !shell.orientation {
                for triangle in &mut triangles {
                    triangle.swap(1, 2);
                }
            }
            let triangles: Vec<[[f64; 3]; 3]> = triangles
                .into_iter()
                .map(|triangle| [clean_point(triangle[0]), clean_point(triangle[1]), clean_point(triangle[2])])
                .filter(|triangle| triangle_normal(*triangle).is_some())
                .collect();
            if triangles.is_empty() {
                return Err(format!(
                    "STEP face #{} could not be tessellated into a valid boundary",
                    face.step_id
                ));
            }
            let (surface_type, radius, bottom_radius, top_radius) = surface_info(&face.surface);
            let mut perimeter = 0.0;
            let mut curved_perimeter = 0.0;
            for bound in &face.bounds {
                let length = loop_length(topology, bound.loop_id);
                perimeter += length;
                if loop_is_curved(topology, bound.loop_id) {
                    curved_perimeter += length;
                }
                if let Some(loop_record) = topology.loops.get(bound.loop_id)
                    && matches!(loop_record.kind, LoopKind::Edge)
                {
                    for oriented in &loop_record.edges {
                        if seen_edges.insert(oriented.edge) {
                            referenced_edges.push(oriented.edge);
                        }
                    }
                }
            }
            if surface_type != "PLANE" && curved_perimeter == 0.0 {
                curved_perimeter = perimeter;
            }
            all_triangles.extend(triangles.iter().copied());
            face_specs.push(ImportedFaceSpec {
                surface_type,
                triangles,
                perimeter,
                curved_perimeter,
                radius,
                bottom_radius,
                top_radius,
            });
        }
    }
    if face_specs.is_empty() {
        return Err("STEP solid has no faces".to_owned());
    }

    let mut edge_specs = Vec::new();
    for edge_id in referenced_edges {
        let edge = topology
            .edges
            .get(edge_id)
            .ok_or_else(|| format!("STEP edge index {edge_id} is out of range"))?;
        let (curve_type, _code, is_line, radius) = curve_info(&edge.curve);
        let samples = if is_line { 1usize } else { 64usize };
        let mut points = Vec::with_capacity(samples + 1);
        for index in 0..=samples {
            let fraction = index as f64 / samples as f64;
            let point = topology
                .edge_point(edge_id, fraction)
                .ok_or_else(|| format!("STEP edge #{} could not be sampled", edge.step_id))?;
            let point = clean_point(point);
            if points
                .last()
                .is_none_or(|last: &[f64; 3]| distance(*last, point) > 1.0e-12)
            {
                points.push(point);
            }
        }
        if points.len() < 2 {
            let start = clean_point(
                topology
                    .vertices
                    .get(edge.start)
                    .map(|vertex| vertex.point)
                    .unwrap_or([0.0; 3]),
            );
            let end = clean_point(
                topology
                    .vertices
                    .get(edge.end)
                    .map(|vertex| vertex.point)
                    .unwrap_or(start),
            );
            points = vec![start, end];
        }
        edge_specs.push(ImportedEdgeSpec {
            points,
            curve_type,
            radius,
        });
    }
    if edge_specs.is_empty() {
        // Fall back to the unique triangle edges for face-only topology solids.
        let mut seen = BTreeSet::new();
        for triangle in &all_triangles {
            for pair in [[0, 1], [1, 2], [2, 0]] {
                let a = triangle[pair[0]];
                let b = triangle[pair[1]];
                let key_a = a.map(|value| (value * 1.0e6).round() as i64);
                let key_b = b.map(|value| (value * 1.0e6).round() as i64);
                let key = if key_a <= key_b {
                    (key_a, key_b)
                } else {
                    (key_b, key_a)
                };
                if seen.insert(key) {
                    edge_specs.push(ImportedEdgeSpec {
                        points: vec![a, b],
                        curve_type: "LINE",
                        radius: None,
                    });
                }
            }
        }
    }
    ImportedShape::from_spec(feature_id, asset_sha256, face_specs, edge_specs)
}
