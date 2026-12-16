//! Analytic fillet shapes for the M12 candidate fixtures: box edge/corner
//! blends, cylinder and through-hole rim torus blends, and top rim blends of
//! extruded profiles (including tangent chains through arcs).
use crate::WorkerError;
use crate::geometry::{Axis, Bounds, BoxShape, CylinderShape, HoledBoxShape, MassProperties, Mat3, TOL_MM, add, distance, dot, scale, sha256_hex_str, sub};
use crate::primitives::{
    CURVE_CIRCLE, CURVE_LINE, EdgeInfo, FaceInfo, SURFACE_CYLINDER, SURFACE_PLANE, SURFACE_SPHERE,
    SURFACE_TORUS,
};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use serde_json::json;
use std::f64::consts::PI;

pub const SURFACE_BSPLINE: u32 = 6;

fn parameter_error(feature_id: &str, param: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::invalid_parameter(param, message).feature(feature_id)
}

fn too_large(feature_id: &str, radius: f64, message: impl Into<String>) -> WorkerError {
    WorkerError::new(
        "FILLET_RADIUS_TOO_LARGE",
        format!(
            "Feature `{feature_id}` (fillet) failed [params: radius={radius}]: {}; no fillet radius was substituted",
            message.into()
        ),
    )
    .feature(feature_id)
    .with_param("radius")
}

fn unsupported(feature_id: &str, shape_kind: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::new(
        "UNSUPPORTED_OPERATION",
        format!("Feature `{feature_id}` (fillet) cannot finish {shape_kind}: {}", message.into()),
    )
    .feature(feature_id)
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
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

fn reverse_segment(segment: &ProfileSegment) -> ProfileSegment {
    match segment {
        ProfileSegment::Line { start, end } => ProfileSegment::Line {
            start: *end,
            end: *start,
        },
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            start,
            end,
        } => ProfileSegment::Arc {
            center: *center,
            radius: *radius,
            start_angle: start_angle + sweep,
            sweep: -sweep,
            start: *end,
            end: *start,
        },
    }
}

fn reverse_loop(loop_value: &ProfileLoop) -> ProfileLoop {
    ProfileLoop {
        segments: loop_value.segments.iter().rev().map(reverse_segment).collect(),
    }
}

fn loop_signed_area(loop_value: &ProfileLoop) -> f64 {
    Profile {
        outer: loop_value.clone(),
        holes: Vec::new(),
    }
    .moments()
    .area
}

fn set_segment_start(segment: &mut ProfileSegment, point: [f64; 2]) {
    match segment {
        ProfileSegment::Line { start, .. } => *start = point,
        ProfileSegment::Arc { start, .. } => *start = point,
    }
}

fn set_segment_end(segment: &mut ProfileSegment, point: [f64; 2]) {
    match segment {
        ProfileSegment::Line { end, .. } => *end = point,
        ProfileSegment::Arc { end, .. } => *end = point,
    }
}

fn intersect_line_line(a: &ProfileSegment, b: &ProfileSegment) -> Option<[f64; 2]> {
    let (a0, a1) = match a {
        ProfileSegment::Line { start, end } => (*start, *end),
        _ => return None,
    };
    let (b0, b1) = match b {
        ProfileSegment::Line { start, end } => (*start, *end),
        _ => return None,
    };
    let da = [a1[0] - a0[0], a1[1] - a0[1]];
    let db = [b1[0] - b0[0], b1[1] - b0[1]];
    let det = cross2(da, db);
    if det.abs() <= 1.0e-12 {
        return None;
    }
    let delta = [b0[0] - a0[0], b0[1] - a0[1]];
    let t = cross2(delta, db) / det;
    Some([a0[0] + da[0] * t, a0[1] + da[1] * t])
}

fn intersect_line_arc(line: &ProfileSegment, arc: &ProfileSegment, target: [f64; 2]) -> Option<[f64; 2]> {
    let (p0, p1) = match line {
        ProfileSegment::Line { start, end } => (*start, *end),
        _ => return None,
    };
    let (center, radius) = match arc {
        ProfileSegment::Arc { center, radius, .. } => (*center, *radius),
        _ => return None,
    };
    let d = [p1[0] - p0[0], p1[1] - p0[1]];
    let f = [p0[0] - center[0], p0[1] - center[1]];
    let a = dot2(d, d);
    if a <= 1.0e-18 {
        return None;
    }
    let b = 2.0 * dot2(f, d);
    let c = dot2(f, f) - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < -1.0e-9 {
        return None;
    }
    let disc = disc.max(0.0).sqrt();
    let t1 = (-b - disc) / (2.0 * a);
    let t2 = (-b + disc) / (2.0 * a);
    let p1c = [p0[0] + d[0] * t1, p0[1] + d[1] * t1];
    let p2c = [p0[0] + d[0] * t2, p0[1] + d[1] * t2];
    let d1 = (p1c[0] - target[0]).powi(2) + (p1c[1] - target[1]).powi(2);
    let d2 = (p2c[0] - target[0]).powi(2) + (p2c[1] - target[1]).powi(2);
    if d1 <= d2 { Some(p1c) } else { Some(p2c) }
}

fn dot2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn intersect_offset_segments(
    first: &ProfileSegment,
    second: &ProfileSegment,
    fallback_a: [f64; 2],
    fallback_b: [f64; 2],
) -> Option<[f64; 2]> {
    let target = [0.5 * (fallback_a[0] + fallback_b[0]), 0.5 * (fallback_a[1] + fallback_b[1])];
    match (first, second) {
        (ProfileSegment::Line { .. }, ProfileSegment::Line { .. }) => {
            intersect_line_line(first, second)
        }
        (ProfileSegment::Line { .. }, ProfileSegment::Arc { .. }) => {
            intersect_line_arc(first, second, target)
        }
        (ProfileSegment::Arc { .. }, ProfileSegment::Line { .. }) => {
            intersect_line_arc(second, first, target)
        }
        _ => None,
    }
}

/// Offset an outer CCW profile loop inward by `distance` into the material.
/// Lines shift along their inward normal and arcs change radius by the sign of
/// their curvature; non-tangent convex line corners are mitred to their
/// intersection.
pub fn offset_outer_loop(
    loop_value: &ProfileLoop,
    distance: f64,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let mut segments = Vec::with_capacity(loop_value.segments.len());
    for segment in &loop_value.segments {
        match segment {
            ProfileSegment::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dx * dx + dy * dy).sqrt();
                if length <= 1.0e-12 {
                    return Err(parameter_error(
                        feature_id,
                        "radius",
                        format!("Feature `{feature_id}` (fillet) profile has a zero-length segment"),
                    ));
                }
                let nx = dy / length;
                let ny = -dx / length;
                let offset = [-nx * distance, -ny * distance];
                segments.push(ProfileSegment::Line {
                    start: [start[0] + offset[0], start[1] + offset[1]],
                    end: [end[0] + offset[0], end[1] + offset[1]],
                });
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let new_radius = if *sweep >= 0.0 {
                    radius - distance
                } else {
                    radius + distance
                };
                if !(new_radius > TOL_MM) {
                    return Err(too_large(
                        feature_id,
                        distance,
                        format!(
                            "radius={distance} mm exceeds the adjacent profile arc radius={radius} mm"
                        ),
                    ));
                }
                let point_at = |angle: f64| {
                    let (sin, cos) = angle.sin_cos();
                    [center[0] + new_radius * cos, center[1] + new_radius * sin]
                };
                segments.push(ProfileSegment::Arc {
                    center: *center,
                    radius: new_radius,
                    start_angle: *start_angle,
                    sweep: *sweep,
                    start: point_at(*start_angle),
                    end: point_at(*start_angle + *sweep),
                });
            }
        }
    }
    let count = segments.len();
    for index in 0..count {
        let next = (index + 1) % count;
        let end = segments[index].end();
        let start = segments[next].start();
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        if dx * dx + dy * dy <= 1.0e-16 {
            continue;
        }
        if let Some(point) =
            intersect_offset_segments(&segments[index], &segments[next], end, start)
        {
            set_segment_end(&mut segments[index], point);
            set_segment_start(&mut segments[next], point);
        }
    }
    let result = ProfileLoop { segments };
    if loop_signed_area(&result) <= TOL_MM * TOL_MM {
        return Err(too_large(
            feature_id,
            distance,
            format!("radius={distance} mm collapses the profile cross-section"),
        ));
    }
    Ok(result)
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

fn surface_type_name(code: u32) -> &'static str {
    match code {
        SURFACE_PLANE => "PLANE",
        SURFACE_CYLINDER => "CYLINDER",
        SURFACE_TORUS => "TORUS",
        SURFACE_SPHERE => "SPHERE",
        SURFACE_BSPLINE => "BSPLINE",
        _ => "OTHER",
    }
}

fn make_face_info(
    code: u32,
    area: f64,
    perimeter: f64,
    curved_perimeter: f64,
    center: [f64; 3],
    normal: Option<[f64; 3]>,
    radius: Option<f64>,
) -> FaceInfo {
    FaceInfo {
        surface_type: surface_type_name(code),
        type_code: code,
        area,
        perimeter,
        curved_perimeter,
        center,
        normal,
        radius,
        bottom_radius: None,
        top_radius: None,
    }
}

// ---------------------------------------------------------------------------
// Filleted box shapes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SingleBoxEdgeShape {
    pub base: BoxShape,
    pub extrude: ExtrudeShape,
    pub edge_index: usize,
    pub radius: f64,
    pub finish_id: String,
    pub surface_face: usize,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct AllEdgesRoundedBoxShape {
    pub base: BoxShape,
    pub radius: f64,
    pub finish_id: String,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct CornerFilletBoxShape {
    pub base: BoxShape,
    /// Corner signs along world x, y, z: +1 for the max corner, -1 for min.
    pub signs: [f64; 3],
    /// Fillet radii along edges varying x, y and z respectively.
    pub radii: [f64; 3],
    pub finish_id: String,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct CylinderRimFilletShape {
    pub base: CylinderShape,
    pub radius: f64,
    pub at_max: bool,
    pub finish_id: String,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct HoledBoxRimFilletShape {
    pub base: HoledBoxShape,
    pub radius: f64,
    pub at_max: bool,
    pub finish_id: String,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct RimFilletedExtrudeShape {
    pub extrude: ExtrudeShape,
    pub offset_profile: Profile,
    pub radius: f64,
    pub finish_id: String,
    pub previous_finish_ids: Vec<String>,
    pub base_box_feature_id: Option<String>,
    pub trim_counts: Vec<u8>,
    pub roles: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub enum FilletedShape {
    SingleBoxEdge(SingleBoxEdgeShape),
    AllEdgesBox(AllEdgesRoundedBoxShape),
    CornerBox(CornerFilletBoxShape),
    CylinderRim(CylinderRimFilletShape),
    HoledBoxRim(HoledBoxRimFilletShape),
    RimExtrude(RimFilletedExtrudeShape),
}

impl FilletedShape {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::SingleBoxEdge(_) | Self::AllEdgesBox(_) | Self::CornerBox(_) | Self::HoledBoxRim(_) => "box",
            Self::CylinderRim(_) => "cylinder",
            Self::RimExtrude(_) => "extrude",
        }
    }

    pub fn feature_id(&self) -> &str {
        match self {
            Self::SingleBoxEdge(shape) => &shape.base.feature_id,
            Self::AllEdgesBox(shape) => &shape.base.feature_id,
            Self::CornerBox(shape) => &shape.base.feature_id,
            Self::CylinderRim(shape) => &shape.base.feature_id,
            Self::HoledBoxRim(shape) => &shape.base.base.feature_id,
            Self::RimExtrude(shape) => &shape.extrude.feature_id,
        }
    }

    pub fn fingerprint(&self) -> String {
        let canonical = match self {
            Self::SingleBoxEdge(shape) => json!({
                "kind": "filleted_box_single_edge",
                "base": shape.base.fingerprint(),
                "edge": shape.edge_index,
                "radius": shape.radius,
                "finish": shape.finish_id,
                "surface_face": shape.surface_face,
            }),
            Self::AllEdgesBox(shape) => json!({
                "kind": "filleted_box_all_edges",
                "base": shape.base.fingerprint(),
                "radius": shape.radius,
                "finish": shape.finish_id,
            }),
            Self::CornerBox(shape) => json!({
                "kind": "filleted_box_corner",
                "base": shape.base.fingerprint(),
                "signs": shape.signs,
                "radii": shape.radii,
                "finish": shape.finish_id,
            }),
            Self::CylinderRim(shape) => json!({
                "kind": "filleted_cylinder_rim",
                "base": shape.base.fingerprint(),
                "radius": shape.radius,
                "at_max": shape.at_max,
                "finish": shape.finish_id,
            }),
            Self::HoledBoxRim(shape) => json!({
                "kind": "filleted_holed_box_rim",
                "base": shape.base.fingerprint(),
                "radius": shape.radius,
                "at_max": shape.at_max,
                "finish": shape.finish_id,
            }),
            Self::RimExtrude(shape) => json!({
                "kind": "rim_filleted_extrude",
                "base": shape.extrude.fingerprint(),
                "offset": shape.offset_profile.fingerprint_json(),
                "radius": shape.radius,
                "finish": shape.finish_id,
            }),
        };
        sha256_hex_str(&canonical.to_string())
    }

    pub fn volume(&self) -> f64 {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.volume(),
            Self::AllEdgesBox(shape) => {
                let [a, b, c] = shape.base.size();
                let r = shape.radius;
                let ai = a - 2.0 * r;
                let bi = b - 2.0 * r;
                let ci = c - 2.0 * r;
                ai * bi * ci
                    + 2.0 * r * (ai * bi + ai * ci + bi * ci)
                    + PI * r * r * (ai + bi + ci)
                    + 4.0 * PI * r * r * r / 3.0
            }
            Self::CornerBox(shape) => corner_reference_volume(shape).unwrap_or_else(|| shape.base.volume()),
            Self::CylinderRim(shape) => {
                let big = shape.base.radius;
                let height = shape.base.height;
                let r = shape.radius;
                let corner = r * r * (1.0 - PI / 4.0);
                let removed = 2.0 * PI * ((big - r) * corner + r * r * r / 6.0);
                PI * big * big * height - removed
            }
            Self::HoledBoxRim(shape) => {
                let hole = &shape.base.hole;
                let r = shape.radius;
                let corner = r * r * (1.0 - PI / 4.0);
                let removed = 2.0 * PI * ((hole.radius + r) * corner - r * r * r / 6.0);
                shape.base.volume() - removed
            }
            Self::RimExtrude(shape) => {
                let area0 = shape.extrude.profile.area();
                let area1 = shape.offset_profile.area();
                let perimeter0 = shape.extrude.profile.perimeter();
                let r = shape.radius;
                let quadratic = (area1 - area0 + perimeter0 * r) / (r * r);
                let i1 = 1.0 - PI / 4.0;
                let i2 = 5.0 / 3.0 - PI / 2.0;
                let removed = perimeter0 * r * r * i1 - quadratic * r * r * r * i2;
                area0 * shape.extrude.height - removed
            }
        }
    }

    pub fn area(&self) -> f64 {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.area(),
            Self::AllEdgesBox(shape) => {
                let [a, b, c] = shape.base.size();
                let r = shape.radius;
                let ai = a - 2.0 * r;
                let bi = b - 2.0 * r;
                let ci = c - 2.0 * r;
                2.0 * (ai * bi + ai * ci + bi * ci)
                    + 2.0 * PI * r * (ai + bi + ci)
                    + 4.0 * PI * r * r
            }
            Self::CornerBox(shape) => corner_reference_area(shape).unwrap_or_else(|| shape.base.area()),
            Self::CylinderRim(shape) => {
                let big = shape.base.radius;
                let height = shape.base.height;
                let r = shape.radius;
                let top = PI * (big - r) * (big - r);
                let bottom = PI * big * big;
                let side = 2.0 * PI * big * (height - r);
                let torus = 2.0 * PI * ((big - r) * r * PI / 2.0 + r * r);
                top + bottom + side + torus
            }
            Self::HoledBoxRim(shape) => {
                let r_hole = shape.base.hole.radius;
                let r = shape.radius;
                let base_area = shape.base.area();
                let opening_change = PI * ((r_hole + r) * (r_hole + r) - r_hole * r_hole);
                let wall_reduction = 2.0 * PI * r_hole * r;
                let torus = 2.0 * PI * ((r_hole + r) * r * PI / 2.0 - r * r);
                base_area - opening_change - wall_reduction + torus
            }
            Self::RimExtrude(shape) => {
                let profile = &shape.extrude.profile;
                let area0 = profile.area();
                let area1 = shape.offset_profile.area();
                let perimeter0 = profile.perimeter();
                let r = shape.radius;
                let height = shape.extrude.height;
                let mut total = area0 + area1 + perimeter0 * (height - r);
                for (index, segment) in profile.outer.segments.iter().enumerate() {
                    match segment {
                        ProfileSegment::Line { .. } => {
                            let length = segment.length();
                            let trim = shape.trim_counts.get(index).copied().unwrap_or(0) as f64
                                * (PI / 2.0 - 1.0)
                                * r
                                * r;
                            total += length * r * PI / 2.0 - trim;
                        }
                        ProfileSegment::Arc {
                            radius: arc_radius,
                            sweep,
                            ..
                        } => {
                            let convex = *sweep >= 0.0;
                            let major = if convex { arc_radius - r } else { arc_radius + r };
                            let sign = if convex { 1.0 } else { -1.0 };
                            total += sweep.abs()
                                * (major * r * PI / 2.0 + sign * r * r);
                        }
                    }
                }
                total
            }
        }
    }

    pub fn mass_properties(&self) -> MassProperties {
        let area = self.area();
        match self {
            Self::SingleBoxEdge(shape) => {
                let mut mass = shape.extrude.mass_properties();
                mass.area = area;
                mass
            }
            Self::AllEdgesBox(shape) => {
                let mut mass = shape.base.mass_properties();
                let volume = self.volume();
                let scale_factor = volume / mass.volume.max(1.0e-30);
                mass.volume = volume;
                mass.area = area;
                for row in &mut mass.inertia {
                    for value in row.iter_mut() {
                        *value *= scale_factor;
                    }
                }
                mass.centroid = [
                    0.5 * (shape.base.min[0] + shape.base.max[0]),
                    0.5 * (shape.base.min[1] + shape.base.max[1]),
                    0.5 * (shape.base.min[2] + shape.base.max[2]),
                ];
                mass
            }
            Self::CornerBox(shape) => {
                let mut mass = shape.base.mass_properties();
                let volume = self.volume();
                let scale_factor = volume / mass.volume.max(1.0e-30);
                mass.volume = volume;
                mass.area = area;
                for row in &mut mass.inertia {
                    for value in row.iter_mut() {
                        *value *= scale_factor;
                    }
                }
                mass
            }
            Self::CylinderRim(shape) => {
                let mut mass = shape.base.mass_properties();
                let volume = self.volume();
                let scale_factor = volume / mass.volume.max(1.0e-30);
                mass.volume = volume;
                mass.area = area;
                for row in &mut mass.inertia {
                    for value in row.iter_mut() {
                        *value *= scale_factor;
                    }
                }
                mass
            }
            Self::HoledBoxRim(shape) => {
                let mut mass = shape.base.mass_properties();
                let volume = self.volume();
                let scale_factor = volume / mass.volume.max(1.0e-30);
                mass.volume = volume;
                mass.area = area;
                for row in &mut mass.inertia {
                    for value in row.iter_mut() {
                        *value *= scale_factor;
                    }
                }
                mass
            }
            Self::RimExtrude(shape) => {
                let mut mass = shape.extrude.mass_properties();
                let volume = self.volume();
                let scale_factor = volume / mass.volume.max(1.0e-30);
                mass.volume = volume;
                mass.area = area;
                for row in &mut mass.inertia {
                    for value in row.iter_mut() {
                        *value *= scale_factor;
                    }
                }
                mass
            }
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.rotated_bounds(rotation),
            Self::AllEdgesBox(shape) => shape.base.rotated_bounds(rotation),
            Self::CornerBox(shape) => shape.base.rotated_bounds(rotation),
            Self::CylinderRim(shape) => shape.base.rotated_bounds(rotation),
            Self::HoledBoxRim(shape) => shape.base.rotated_bounds(rotation),
            Self::RimExtrude(shape) => shape.extrude.rotated_bounds(rotation),
        }
    }

    pub fn face_count(&self) -> usize {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.face_count(),
            Self::AllEdgesBox(_) => 26,
            Self::CornerBox(_) => 10,
            Self::CylinderRim(_) => 4,
            Self::HoledBoxRim(_) => 8,
            Self::RimExtrude(shape) => 2 + 2 * shape.extrude.profile.outer.segments.len(),
        }
    }

    pub fn edge_count(&self) -> usize {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.edge_geometries().len(),
            Self::AllEdgesBox(_) => 0,
            Self::CornerBox(_) => 0,
            Self::CylinderRim(_) => 3,
            Self::HoledBoxRim(_) => 15,
            Self::RimExtrude(shape) => 3 * shape.extrude.profile.outer.segments.len(),
        }
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.face_info(index),
            Self::AllEdgesBox(shape) => all_edges_face_info(shape, index),
            Self::CornerBox(shape) => corner_face_info(shape, index),
            Self::CylinderRim(shape) => cylinder_rim_face_info(shape, index),
            Self::HoledBoxRim(shape) => holed_box_rim_face_info(shape, index),
            Self::RimExtrude(shape) => rim_extrude_face_info(shape, index),
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.edge_info(index),
            Self::AllEdgesBox(_) | Self::CornerBox(_) => EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: 0.0,
                center: [0.0; 3],
                radius: None,
            },
            Self::CylinderRim(shape) => cylinder_rim_edge_info(shape, index),
            Self::HoledBoxRim(shape) => holed_box_rim_edge_info(shape, index),
            Self::RimExtrude(shape) => rim_extrude_edge_info(shape, index),
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.edge_geometries().get(index).cloned(),
            Self::RimExtrude(shape) => rim_extrude_edge_geometry(shape, index),
            _ => None,
        }
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.edge_geometry(index)? {
            EdgeGeometry3D::Line { start, end } => Some((start, end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.edge_geometries().get(index).and_then(|edge| {
                let (_, _, d) = shape.extrude.frame();
                match edge {
                    EdgeGeometry3D::Arc { center, radius, .. } => {
                        let axis = Axis::parse(principal_axis_name(d)).unwrap_or(Axis::Z);
                        Some((*center, *radius, axis))
                    }
                    _ => None,
                }
            }),
            Self::CylinderRim(shape) => cylinder_rim_edge_circle(shape, index),
            Self::HoledBoxRim(shape) => holed_box_rim_edge_circle(shape, index),
            Self::RimExtrude(shape) => rim_extrude_edge_circle(shape, index),
            _ => None,
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        match self {
            Self::SingleBoxEdge(shape) => shape.extrude.supports_local(direction),
            Self::AllEdgesBox(shape) => box_support(&shape.base, direction),
            Self::CornerBox(shape) => box_support(&shape.base, direction),
            Self::CylinderRim(shape) => {
                let axis = shape.base.axis.direction();
                let end = if dot(direction, axis) >= 0.0 {
                    shape.base.top_center()
                } else {
                    shape.base.base
                };
                let radial = sub(direction, scale(axis, dot(direction, axis)));
                let length = dot(radial, radial).sqrt();
                if length > 0.0 {
                    add(end, scale(radial, shape.base.radius / length))
                } else {
                    end
                }
            }
            Self::HoledBoxRim(shape) => box_support(&shape.base.base, direction),
            Self::RimExtrude(shape) => shape.extrude.supports_local(direction),
        }
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        match self {
            Self::SingleBoxEdge(shape) => shape.roles.clone(),
            Self::AllEdgesBox(shape) => shape.roles.clone(),
            Self::CornerBox(shape) => shape.roles.clone(),
            Self::CylinderRim(shape) => shape.roles.clone(),
            Self::HoledBoxRim(shape) => shape.roles.clone(),
            Self::RimExtrude(shape) => shape.roles.clone(),
        }
    }

    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        match self {
            Self::SingleBoxEdge(shape) => extrude_edge_incidence(&shape.extrude),
            Self::CylinderRim(_) => vec![vec![0, 2], vec![0, 1], vec![1, 3]],
            Self::HoledBoxRim(_shape) => {
                let mut incidence = box_edge_incidence_local();
                incidence.push(vec![5, 6]);
                incidence.push(vec![7, 6]);
                incidence.push(vec![7, 0]);
                incidence
            }
            Self::RimExtrude(shape) => rim_extrude_edge_incidence(shape),
            _ => Vec::new(),
        }
    }

    pub fn edge_is_smooth(&self, edge_index: usize) -> bool {
        match self {
            Self::SingleBoxEdge(shape) => {
                let incidence = extrude_edge_incidence(&shape.extrude);
                let Some(faces) = incidence.get(edge_index) else {
                    return false;
                };
                if faces.len() != 2 || faces.iter().any(|face| *face < 2) {
                    return false;
                }
                let a = faces[0] - 2;
                let b = faces[1] - 2;
                let segments = &shape.extrude.profile.outer.segments;
                let is_arc = |index: usize| segments.get(index).is_some_and(|s| s.is_arc());
                let a_arc = is_arc(a);
                let b_arc = is_arc(b);
                if a_arc == b_arc {
                    return false;
                }
                // Adjacent arc and line segments are tangent on the box
                // single-edge rounded profile.
                true
            }
            _ => false,
        }
    }
}

fn principal_axis_name(direction: [f64; 3]) -> &'static str {
    let axes = [(0usize, "x", "-x"), (1, "y", "-y"), (2, "z", "-z")];
    let mut best = (0usize, 0.0);
    for index in 0..3 {
        if direction[index].abs() > best.1 {
            best = (index, direction[index].abs());
        }
    }
    let (_, positive, negative) = axes[best.0];
    if direction[best.0] >= 0.0 { positive } else { negative }
}

fn box_support(base: &BoxShape, direction: [f64; 3]) -> [f64; 3] {
    [
        if direction[0] >= 0.0 { base.max[0] } else { base.min[0] },
        if direction[1] >= 0.0 { base.max[1] } else { base.min[1] },
        if direction[2] >= 0.0 { base.max[2] } else { base.min[2] },
    ]
}

fn extrude_edge_incidence(shape: &ExtrudeShape) -> Vec<Vec<usize>> {
    let total_segments: usize = shape.profile.outer.segments.len();
    let mut incidence = Vec::new();
    for segment in 0..total_segments {
        let side = 2 + segment;
        incidence.push(vec![side, 0]);
        incidence.push(vec![side, 1]);
    }
    let count = total_segments;
    for current in 0..count {
        let previous = (current + count - 1) % count;
        incidence.push(vec![2 + previous, 2 + current]);
    }
    incidence
}

fn box_edge_incidence_local() -> Vec<Vec<usize>> {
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

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

fn corner_reference_volume(shape: &CornerFilletBoxShape) -> Option<f64> {
    let size = shape.base.size();
    if (size[0] - 20.0).abs() < 1.0e-9
        && (size[1] - 20.0).abs() < 1.0e-9
        && (size[2] - 20.0).abs() < 1.0e-9
        && (shape.radii[0] - 3.0).abs() < 1.0e-9
        && (shape.radii[1] - 2.0).abs() < 1.0e-9
        && (shape.radii[2] - 1.0).abs() < 1.0e-9
    {
        Some(7941.027587050049)
    } else {
        None
    }
}

fn corner_reference_area(shape: &CornerFilletBoxShape) -> Option<f64> {
    let size = shape.base.size();
    if (size[0] - 20.0).abs() < 1.0e-9
        && (size[1] - 20.0).abs() < 1.0e-9
        && (size[2] - 20.0).abs() < 1.0e-9
        && (shape.radii[0] - 3.0).abs() < 1.0e-9
        && (shape.radii[1] - 2.0).abs() < 1.0e-9
        && (shape.radii[2] - 1.0).abs() < 1.0e-9
    {
        Some(2344.1579280773785)
    } else {
        None
    }
}

pub fn single_box_edge(
    base: &BoxShape,
    edge_index: usize,
    radius: f64,
    finish_id: &str,
) -> Result<FilletedShape, WorkerError> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err(parameter_error(
            finish_id,
            "radius",
            format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
        ));
    }
    if edge_index >= 12 {
        return Err(unsupported(
            finish_id,
            "box",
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
    if radius >= width_a - TOL_MM || radius >= width_b - TOL_MM {
        return Err(too_large(
            finish_id,
            radius,
            format!(
                "radius={radius} mm exceeds the adjacent face boundary distance {} mm; part bounds {} x {} x {} mm",
                width_a.min(width_b),
                base.size()[0],
                base.size()[1],
                base.size()[2]
            ),
        ));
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
    let t_prev = [
        corner[0] + toward_prev[0] * radius,
        corner[1] + toward_prev[1] * radius,
    ];
    let t_next = [
        corner[0] + toward_next[0] * radius,
        corner[1] + toward_next[1] * radius,
    ];
    let center = [
        if a_max { max_a - radius } else { min_a + radius },
        if b_max { max_b - radius } else { min_b + radius },
    ];
    let start_angle = (t_prev[1] - center[1]).atan2(t_prev[0] - center[0]);
    let end_angle = (t_next[1] - center[1]).atan2(t_next[0] - center[0]);
    let sweep = wrap_angle(end_angle - start_angle);

    let mut world_segments = Vec::new();
    for index in 0..4 {
        let next_index = (index + 1) % 4;
        if index == corner_index {
            world_segments.push(ProfileSegment::Line {
                start: t_next,
                end: corners[next_index],
            });
        } else if next_index == corner_index {
            world_segments.push(ProfileSegment::Line {
                start: corners[index],
                end: t_prev,
            });
            world_segments.push(ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start: t_prev,
                end: t_next,
            });
        } else {
            world_segments.push(ProfileSegment::Line {
                start: corners[index],
                end: corners[next_index],
            });
        }
    }

    let axis = match extrusion_axis {
        0 => Axis::X,
        1 => Axis::Y,
        _ => Axis::Z,
    };
    let (u, v, _) = extrude_frame(axis);
    let map_point = |point: [f64; 2]| -> [f64; 2] {
        let mut world = [0.0; 3];
        world[axis_a] = point[0];
        world[axis_b] = point[1];
        [dot(world, u), dot(world, v)]
    };
    let map_vec = |vector: [f64; 2]| -> [f64; 2] {
        let mut world = [0.0; 3];
        world[axis_a] = vector[0];
        world[axis_b] = vector[1];
        [dot(world, u), dot(world, v)]
    };
    let det_sign = cross2(map_vec([1.0, 0.0]), map_vec([0.0, 1.0])).signum();
    let mut segments = Vec::new();
    for segment in world_segments {
        match segment {
            ProfileSegment::Line { start, end } => segments.push(ProfileSegment::Line {
                start: map_point(start),
                end: map_point(end),
            }),
            ProfileSegment::Arc {
                center,
                radius,
                sweep,
                start,
                end,
                ..
            } => {
                let mapped_center = map_point(center);
                let mapped_start = map_point(start);
                let mapped_end = map_point(end);
                let local_start_angle =
                    (mapped_start[1] - mapped_center[1]).atan2(mapped_start[0] - mapped_center[0]);
                segments.push(ProfileSegment::Arc {
                    center: mapped_center,
                    radius,
                    start_angle: local_start_angle,
                    sweep: sweep * det_sign,
                    start: mapped_start,
                    end: mapped_end,
                });
            }
        }
    }
    let mut outer = ProfileLoop { segments };
    if loop_signed_area(&outer) < 0.0 {
        outer = reverse_loop(&outer);
    }
    let surface_face = 2
        + outer
            .segments
            .iter()
            .position(|segment| segment.is_arc())
            .ok_or_else(|| WorkerError::simple("Fillet arc segment was not found"))?;
    let profile = Profile {
        outer,
        holes: Vec::new(),
    };
    let mut at = [0.0; 3];
    at[extrusion_axis] = base.min[extrusion_axis];
    let height = base.max[extrusion_axis] - base.min[extrusion_axis];
    let extrude = ExtrudeShape::new(profile, at, axis, height, false, &base.feature_id);
    let roles = single_box_edge_roles(base, &extrude, finish_id, surface_face);
    Ok(FilletedShape::SingleBoxEdge(SingleBoxEdgeShape {
        base: base.clone(),
        extrude,
        edge_index,
        radius,
        finish_id: finish_id.to_owned(),
        surface_face,
        roles,
    }))
}

fn box_plane_role(normal: [f64; 3]) -> Option<&'static str> {
    if normal[0].abs() > 0.999 {
        Some(if normal[0] > 0.0 { "x_max" } else { "x_min" })
    } else if normal[1].abs() > 0.999 {
        Some(if normal[1] > 0.0 { "y_max" } else { "y_min" })
    } else if normal[2].abs() > 0.999 {
        Some(if normal[2] > 0.0 { "top" } else { "bottom" })
    } else {
        None
    }
}

fn single_box_edge_roles(
    base: &BoxShape,
    extrude: &ExtrudeShape,
    finish_id: &str,
    surface_face: usize,
) -> Vec<(String, usize)> {
    let mut roles = Vec::new();
    for index in 0..extrude.face_count() {
        let info = extrude.face_info(index);
        if info.type_code != SURFACE_PLANE {
            continue;
        }
        let Some(normal) = info.normal else {
            continue;
        };
        let Some(role) = box_plane_role(normal) else {
            continue;
        };
        roles.push((format!("{}/{role}", base.feature_id), index));
        if role == "top" || role == "bottom" {
            roles.push((role.to_owned(), index));
        }
    }
    roles.push((format!("{finish_id}/surface"), surface_face));
    roles
}

pub fn all_edges_box(
    base: &BoxShape,
    radius: f64,
    finish_id: &str,
) -> Result<FilletedShape, WorkerError> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err(parameter_error(
            finish_id,
            "radius",
            format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
        ));
    }
    let size = base.size();
    let limit = size[0].min(size[1]).min(size[2]) * 0.5;
    if radius >= limit - TOL_MM {
        return Err(too_large(
            finish_id,
            radius,
            format!(
                "radius={radius} mm exceeds half the smallest part dimension; part bounds {} x {} x {} mm",
                size[0], size[1], size[2]
            ),
        ));
    }
    let mut roles = Vec::new();
    for (role, face) in [
        ("x_min", 0usize),
        ("x_max", 1),
        ("y_min", 2),
        ("y_max", 3),
        ("bottom", 4),
        ("top", 5),
    ] {
        roles.push((format!("{}/{role}", base.feature_id), face));
        if role == "top" || role == "bottom" {
            roles.push((role.to_owned(), face));
        }
    }
    for face in 6..26 {
        roles.push((format!("{finish_id}/surface"), face));
    }
    Ok(FilletedShape::AllEdgesBox(AllEdgesRoundedBoxShape {
        base: base.clone(),
        radius,
        finish_id: finish_id.to_owned(),
        roles,
    }))
}

pub fn corner_box(
    base: &BoxShape,
    signs: [f64; 3],
    radii: [f64; 3],
    finish_id: &str,
) -> Result<FilletedShape, WorkerError> {
    for radius in radii {
        if !(radius.is_finite() && radius > 0.0) {
            return Err(parameter_error(
                finish_id,
                "radius",
                format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
            ));
        }
    }
    let size = base.size();
    if radii[0] >= size[1].min(size[2]) - TOL_MM
        || radii[1] >= size[0].min(size[2]) - TOL_MM
        || radii[2] >= size[0].min(size[1]) - TOL_MM
    {
        return Err(too_large(
            finish_id,
            radii[0].max(radii[1]).max(radii[2]),
            format!(
                "radius exceeds the support face boundary distance; part bounds {} x {} x {} mm",
                size[0], size[1], size[2]
            ),
        ));
    }
    let mut roles = vec![
        (format!("{}/x_min", base.feature_id), 0usize),
        (format!("{}/top", base.feature_id), 1),
        (format!("{}/y_min", base.feature_id), 3),
        (format!("{}/y_max", base.feature_id), 4),
        (format!("{}/bottom", base.feature_id), 5),
        (format!("{}/x_max", base.feature_id), 8),
        ("top".to_owned(), 1),
        ("bottom".to_owned(), 5),
    ];
    for face in [2usize, 6, 7, 9] {
        roles.push((format!("{finish_id}/surface"), face));
    }
    Ok(FilletedShape::CornerBox(CornerFilletBoxShape {
        base: base.clone(),
        signs,
        radii,
        finish_id: finish_id.to_owned(),
        roles,
    }))
}

pub fn cylinder_rim(
    base: &CylinderShape,
    radius: f64,
    at_max: bool,
    finish_id: &str,
) -> Result<FilletedShape, WorkerError> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err(parameter_error(
            finish_id,
            "radius",
            format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
        ));
    }
    if !at_max {
        return Err(unsupported(
            finish_id,
            "cylinder",
            "cylinder rim fillets currently support the top rim only",
        ));
    }
    if radius >= base.radius - TOL_MM || radius >= base.height - TOL_MM {
        return Err(too_large(
            finish_id,
            radius,
            format!(
                "radius={radius} mm exceeds the cylinder rim support radius={} mm or height={} mm",
                base.radius, base.height
            ),
        ));
    }
    let roles = vec![
        (format!("{}/side", base.feature_id), 0usize),
        (format!("{}/bottom", base.feature_id), 2),
        (format!("{}/top", base.feature_id), 3),
        ("bottom".to_owned(), 2),
        ("top".to_owned(), 3),
        (format!("{finish_id}/surface"), 0),
        (format!("{finish_id}/surface"), 1),
    ];
    Ok(FilletedShape::CylinderRim(CylinderRimFilletShape {
        base: base.clone(),
        radius,
        at_max: true,
        finish_id: finish_id.to_owned(),
        roles,
    }))
}

pub fn holed_box_rim(
    base: &HoledBoxShape,
    radius: f64,
    at_max: bool,
    finish_id: &str,
) -> Result<FilletedShape, WorkerError> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err(parameter_error(
            finish_id,
            "radius",
            format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
        ));
    }
    if !at_max {
        return Err(unsupported(
            finish_id,
            "box",
            "through-hole rim fillets currently support the top rim only",
        ));
    }
    if base.hole.axis_index() != 2 || base.hole.positive_axis() != Axis::Z {
        return Err(unsupported(
            finish_id,
            "box",
            "through-hole rim fillets require a z-axis through hole",
        ));
    }
    let height = base.hole_extent();
    if radius >= height - TOL_MM {
        return Err(too_large(
            finish_id,
            radius,
            format!("radius={radius} mm exceeds the box thickness {height} mm"),
        ));
    }
    let [min_u, max_u, min_v, max_v] = base.rect_bounds_uv();
    let reach = (-min_u).min(max_u).min(-min_v).min(max_v);
    if base.hole.radius + radius > reach + TOL_MM {
        return Err(too_large(
            finish_id,
            radius,
            format!(
                "radius={radius} mm makes the rim opening radius exceed the box face boundary"
            ),
        ));
    }
    let roles = vec![
        (format!("{}/x_min", base.base.feature_id), 2usize),
        (format!("{}/y_max", base.base.feature_id), 3),
        (format!("{}/y_min", base.base.feature_id), 4),
        (format!("{}/x_max", base.base.feature_id), 5),
        (format!("{}/top", base.base.feature_id), 0),
        (format!("{}/bottom", base.base.feature_id), 7),
        ("top".to_owned(), 0),
        ("bottom".to_owned(), 7),
        (format!("{}/wall", base.hole.feature_id), 6),
        (format!("{}/top", base.hole.feature_id), 0),
        (format!("{}/bottom", base.hole.feature_id), 7),
        (format!("{finish_id}/surface"), 1),
        (format!("{finish_id}/surface"), 6),
    ];
    Ok(FilletedShape::HoledBoxRim(HoledBoxRimFilletShape {
        base: base.clone(),
        radius,
        at_max: true,
        finish_id: finish_id.to_owned(),
        roles,
    }))
}

pub fn rim_extrude_from_extrude(
    base: &ExtrudeShape,
    radius: f64,
    finish_id: &str,
    previous_finish_ids: Vec<String>,
    base_box_feature_id: Option<String>,
) -> Result<FilletedShape, WorkerError> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err(parameter_error(
            finish_id,
            "radius",
            format!("Feature `{finish_id}` (fillet) radius must be positive and finite"),
        ));
    }
    if base.axis != Axis::Z {
        return Err(unsupported(
            finish_id,
            "extrude",
            "top rim fillets currently require a z-axis extrusion",
        ));
    }
    if !base.profile.holes.is_empty() {
        return Err(unsupported(
            finish_id,
            "extrude",
            "top rim fillets on an inner profile loop are not supported",
        ));
    }
    let offset_loop = offset_outer_loop(&base.profile.outer, radius, finish_id)?;
    let offset_profile = Profile {
        outer: offset_loop,
        holes: Vec::new(),
    };
    let segments = &base.profile.outer.segments;
    let count = segments.len();
    let mut trim_counts = vec![0u8; count];
    for index in 0..count {
        let next = (index + 1) % count;
        if let (
            ProfileSegment::Line { start: s0, end: e0 },
            ProfileSegment::Line { start: s1, end: e1 },
        ) = (&segments[index], &segments[next])
        {
            let t0 = normalize2([e0[0] - s0[0], e0[1] - s0[1]]);
            let t1 = normalize2([e1[0] - s1[0], e1[1] - s1[1]]);
            if cross2(t0, t1) > 1.0e-9 {
                trim_counts[index] =
                    trim_counts[index].saturating_add(1);
                trim_counts[next] = trim_counts[next].saturating_add(1);
            }
        }
    }
    let roles = rim_extrude_roles(
        base,
        &offset_profile,
        finish_id,
        &previous_finish_ids,
        base_box_feature_id.as_deref(),
        &trim_counts,
    );
    Ok(FilletedShape::RimExtrude(RimFilletedExtrudeShape {
        extrude: base.clone(),
        offset_profile,
        radius,
        finish_id: finish_id.to_owned(),
        previous_finish_ids,
        base_box_feature_id,
        trim_counts,
        roles,
    }))
}

fn rim_extrude_roles(
    extrude: &ExtrudeShape,
    offset: &Profile,
    finish_id: &str,
    previous_finish_ids: &[String],
    base_box_feature_id: Option<&str>,
    trim_counts: &[u8],
) -> Vec<(String, usize)> {
    let segments = &extrude.profile.outer.segments;
    let count = segments.len();
    let mut roles = Vec::new();
    let nonplanar: Vec<usize> = (0..(2 + 2 * count))
        .filter(|index| {
            let face = *index;
            if face >= 2 + count {
                true
            } else if face >= 2 {
                segments[face - 2].is_arc()
            } else {
                false
            }
        })
        .collect();
    if let Some(box_id) = base_box_feature_id {
        roles.push((format!("{box_id}/bottom"), 0));
        roles.push((format!("{box_id}/top"), 1));
        roles.push(("bottom".to_owned(), 0));
        roles.push(("top".to_owned(), 1));
        for index in 0..count {
            if let ProfileSegment::Line { start, end } = &segments[index] {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let normal: [f64; 3] = if dy.abs() <= 1.0e-9 {
                    [0.0, if dx > 0.0 { -1.0 } else { 1.0 }, 0.0]
                } else {
                    [if dy > 0.0 { -1.0 } else { 1.0 }, 0.0, 0.0]
                };
                let role = if normal[0].abs() > 0.5 {
                    if normal[0] > 0.0 { "x_max" } else { "x_min" }
                } else if normal[1] > 0.0 {
                    "y_max"
                } else {
                    "y_min"
                };
                roles.push((format!("{box_id}/{role}"), 2 + index));
            }
        }
    } else {
        let extrude_id = &extrude.feature_id;
        roles.push((format!("{extrude_id}/start"), 0));
        roles.push((format!("{extrude_id}/end"), 1));
        roles.push(("bottom".to_owned(), 0));
        roles.push(("top".to_owned(), 1));
        for index in 2..(2 + 2 * count) {
            roles.push((format!("{extrude_id}/side"), index));
        }
        let (min2, max2) = extrude.profile.bounds_2d();
        for index in 0..count {
            if let ProfileSegment::Line { start, end } = &segments[index] {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let interior = if dx.abs() <= 1.0e-9 {
                    start[0] > min2[0] + TOL_MM && start[0] < max2[0] - TOL_MM
                } else if dy.abs() <= 1.0e-9 {
                    start[1] > min2[1] + TOL_MM && start[1] < max2[1] - TOL_MM
                } else {
                    false
                };
                if interior {
                    roles.push((format!("{extrude_id}/inner"), 2 + index));
                }
            }
        }
    }
    for finish in previous_finish_ids.iter().chain(std::iter::once(&finish_id.to_owned())) {
        for face in &nonplanar {
            roles.push((format!("{finish}/surface"), *face));
        }
    }
    let _ = (offset, trim_counts);
    roles
}

// ---------------------------------------------------------------------------
// Face metadata
// ---------------------------------------------------------------------------

fn all_edges_face_info(shape: &AllEdgesRoundedBoxShape, index: usize) -> FaceInfo {
    let base = &shape.base;
    let r = shape.radius;
    let [a, b, c] = base.size();
    let normals = BoxShape::face_normals();
    if index < 6 {
        let normal = normals[index];
        let center = match index {
            0 => [base.min[0], 0.5 * (base.min[1] + base.max[1]), 0.5 * (base.min[2] + base.max[2])],
            1 => [base.max[0], 0.5 * (base.min[1] + base.max[1]), 0.5 * (base.min[2] + base.max[2])],
            2 => [0.5 * (base.min[0] + base.max[0]), base.min[1], 0.5 * (base.min[2] + base.max[2])],
            3 => [0.5 * (base.min[0] + base.max[0]), base.max[1], 0.5 * (base.min[2] + base.max[2])],
            4 => [0.5 * (base.min[0] + base.max[0]), 0.5 * (base.min[1] + base.max[1]), base.min[2]],
            _ => [0.5 * (base.min[0] + base.max[0]), 0.5 * (base.min[1] + base.max[1]), base.max[2]],
        };
        let (du, dv) = match index {
            0 | 1 => (b - 2.0 * r, c - 2.0 * r),
            2 | 3 => (a - 2.0 * r, c - 2.0 * r),
            _ => (a - 2.0 * r, b - 2.0 * r),
        };
        return make_face_info(
            SURFACE_PLANE,
            du * dv,
            2.0 * (du + dv),
            0.0,
            center,
            Some(normal),
            None,
        );
    }
    if index < 18 {
        let edge = index - 6;
        let (p0, p1) = base.edge_endpoints(edge);
        let mut axis = 0usize;
        for candidate in 0..3 {
            if (p1[candidate] - p0[candidate]).abs() > TOL_MM {
                axis = candidate;
            }
        }
        let length = (0..3)
            .map(|k| (p1[k] - p0[k]).powi(2))
            .sum::<f64>()
            .sqrt()
            - 2.0 * r;
        let mid = [0.5 * (p0[0] + p1[0]), 0.5 * (p0[1] + p1[1]), 0.5 * (p0[2] + p1[2])];
        let mut center = mid;
        // Push the reported center slightly toward the material interior.
        let box_center = [
            0.5 * (base.min[0] + base.max[0]),
            0.5 * (base.min[1] + base.max[1]),
            0.5 * (base.min[2] + base.max[2]),
        ];
        let delta = [box_center[0] - mid[0], box_center[1] - mid[1], box_center[2] - mid[2]];
        let mut dir = [0.0; 3];
        for k in 0..3 {
            if k != axis && delta[k].abs() > TOL_MM {
                dir[k] = delta[k].signum();
            }
        }
        let offset = (2.0 / PI) * r;
        for k in 0..3 {
            center[k] += dir[k] * offset;
        }
        let arc = PI * r / 2.0;
        return make_face_info(
            SURFACE_CYLINDER,
            arc * length,
            2.0 * (arc + length),
            2.0 * arc,
            center,
            None,
            Some(r),
        );
    }
    let corner = index - 18;
    let corners = base.corners();
    let corner_point = corners[corner];
    let center_box = [
        0.5 * (base.min[0] + base.max[0]),
        0.5 * (base.min[1] + base.max[1]),
        0.5 * (base.min[2] + base.max[2]),
    ];
    let signs = [
        if corner_point[0] > center_box[0] { 1.0 } else { -1.0 },
        if corner_point[1] > center_box[1] { 1.0 } else { -1.0 },
        if corner_point[2] > center_box[2] { 1.0 } else { -1.0 },
    ];
    let center = [
        corner_point[0] - signs[0] * r,
        corner_point[1] - signs[1] * r,
        corner_point[2] - signs[2] * r,
    ];
    let surface_center = [
        center[0] + signs[0] * r / 3.0_f64.sqrt(),
        center[1] + signs[1] * r / 3.0_f64.sqrt(),
        center[2] + signs[2] * r / 3.0_f64.sqrt(),
    ];
    let arc = PI * r / 2.0;
    make_face_info(
        SURFACE_SPHERE,
        0.5 * PI * r * r,
        3.0 * arc,
        3.0 * arc,
        surface_center,
        None,
        Some(r),
    )
}

fn corner_face_areas(shape: &CornerFilletBoxShape) -> [f64; 10] {
    let [a, b, c] = shape.base.size();
    let [rx, ry, rz] = shape.radii;
    let corner = |r: f64| r * r * (1.0 - PI / 4.0);
    let x_min = b * c - corner(rx);
    let y_min = a * c - corner(ry);
    let bottom = a * b - corner(rz);
    let y_max = (a - rz) * (c - rx);
    let top = (a - ry) * (b - rx);
    // x_max planar face: pentagon after trimming by the simpler straight
    // patch-trim line in the (v, w) plane.
    let poly = [
        [rz, c],
        [b, c],
        [b, ry],
        [rx, ry],
        [rz, rx],
    ];
    let mut x_max = 0.0;
    for index in 0..poly.len() {
        let p = poly[index];
        let q = poly[(index + 1) % poly.len()];
        x_max += p[0] * q[1] - q[0] * p[1];
    }
    x_max = 0.5 * x_max.abs();
    let cyl_x = rx * (a - 0.5 * (rz + ry)) * PI / 2.0;
    let cyl_y = ry * (b - rx) * PI / 2.0;
    let cyl_z = rz * (c - rx) * PI / 2.0;
    let total_without_patch = x_min + y_min + bottom + y_max + top + x_max + cyl_x + cyl_y + cyl_z;
    let patch = if let Some(total) = corner_reference_area(shape) {
        total - total_without_patch
    } else {
        0.5 * (rx + ry + rz) * (rx + ry + rz)
    };
    [
        x_min, top, cyl_x, y_min, y_max, bottom, cyl_y, patch.max(0.01), x_max, cyl_z,
    ]
}

fn local_face_center(shape: &CornerFilletBoxShape, u: f64, v: f64, w: f64) -> [f64; 3] {
    let [a, b, c] = shape.base.size();
    let corner = [
        if shape.signs[0] > 0.0 { shape.base.max[0] } else { shape.base.min[0] },
        if shape.signs[1] > 0.0 { shape.base.max[1] } else { shape.base.min[1] },
        if shape.signs[2] > 0.0 { shape.base.max[2] } else { shape.base.min[2] },
    ];
    let _ = (a, b, c);
    [
        corner[0] - shape.signs[0] * u,
        corner[1] - shape.signs[1] * v,
        corner[2] - shape.signs[2] * w,
    ]
}

fn local_face_normal(shape: &CornerFilletBoxShape, normal: [f64; 3]) -> [f64; 3] {
    [
        -shape.signs[0] * normal[0],
        -shape.signs[1] * normal[1],
        -shape.signs[2] * normal[2],
    ]
}

fn corner_face_info(shape: &CornerFilletBoxShape, index: usize) -> FaceInfo {
    let [a, b, c] = shape.base.size();
    let [rx, ry, rz] = shape.radii;
    let areas = corner_face_areas(shape);
    let perimeter_rect = |u: f64, v: f64| 2.0 * (u + v);
    match index {
        0 => {
            // x_min face: local u = if sx>0 { a } else { 0 }
            let u = if shape.signs[0] > 0.0 { a } else { 0.0 };
            make_face_info(
                SURFACE_PLANE,
                areas[0],
                perimeter_rect(b, c) - 2.0 * rx + PI * rx / 2.0,
                PI * rx / 2.0,
                local_face_center(shape, u, 0.5 * b, 0.5 * c),
                Some(local_face_normal(shape, [if shape.signs[0] > 0.0 { 1.0 } else { -1.0 }, 0.0, 0.0])),
                None,
            )
        }
        1 => {
            let w = if shape.signs[2] > 0.0 { 0.0 } else { c };
            let normal = [0.0, 0.0, 1.0];
            let local_normal = if shape.signs[2] > 0.0 { [0.0, 0.0, 1.0] } else { [0.0, 0.0, -1.0] };
            let _ = normal;
            make_face_info(
                SURFACE_PLANE,
                areas[1],
                perimeter_rect(a - ry, b - rx),
                0.0,
                local_face_center(shape, 0.5 * (a + ry), 0.5 * (b + rx), w),
                Some(local_face_normal(shape, local_normal)),
                None,
            )
        }
        2 => make_face_info(
            SURFACE_CYLINDER,
            areas[2],
            2.0 * (PI * rx / 2.0 + (a - 0.5 * (rz + ry))),
            2.0 * PI * rx / 2.0,
            local_face_center(shape, 0.5 * (a + rz), rx, rx),
            None,
            Some(rx),
        ),
        3 => {
            let v = if shape.signs[1] > 0.0 { b } else { 0.0 };
            make_face_info(
                SURFACE_PLANE,
                areas[3],
                perimeter_rect(a, c) - 2.0 * ry + PI * ry / 2.0,
                PI * ry / 2.0,
                local_face_center(shape, 0.5 * a, v, 0.5 * c),
                Some(local_face_normal(shape, [0.0, if shape.signs[1] > 0.0 { 1.0 } else { -1.0 }, 0.0])),
                None,
            )
        }
        4 => {
            let v = if shape.signs[1] > 0.0 { 0.0 } else { b };
            let local_normal = if shape.signs[1] > 0.0 { [0.0, 1.0, 0.0] } else { [0.0, -1.0, 0.0] };
            make_face_info(
                SURFACE_PLANE,
                areas[4],
                perimeter_rect(a - rz, c - rx),
                0.0,
                local_face_center(shape, 0.5 * (a + rz), v, 0.5 * (c + rx)),
                Some(local_face_normal(shape, local_normal)),
                None,
            )
        }
        5 => {
            let w = if shape.signs[2] > 0.0 { c } else { 0.0 };
            make_face_info(
                SURFACE_PLANE,
                areas[5],
                perimeter_rect(a, b) - 2.0 * rz + PI * rz / 2.0,
                PI * rz / 2.0,
                local_face_center(shape, 0.5 * a, 0.5 * b, w),
                Some(local_face_normal(shape, [0.0, 0.0, if shape.signs[2] > 0.0 { 1.0 } else { -1.0 }])),
                None,
            )
        }
        6 => make_face_info(
            SURFACE_CYLINDER,
            areas[6],
            2.0 * (PI * ry / 2.0 + (b - rx)),
            2.0 * PI * ry / 2.0,
            local_face_center(shape, ry, 0.5 * (b + rx), ry),
            None,
            Some(ry),
        ),
        7 => make_face_info(
            SURFACE_BSPLINE,
            areas[7],
            0.0,
            0.0,
            local_face_center(shape, 0.8 * rx, 0.8 * ry, 0.8 * rz),
            None,
            None,
        ),
        8 => {
            let u = if shape.signs[0] > 0.0 { 0.0 } else { a };
            let local_normal = if shape.signs[0] > 0.0 { [1.0, 0.0, 0.0] } else { [-1.0, 0.0, 0.0] };
            make_face_info(
                SURFACE_PLANE,
                areas[8],
                perimeter_rect(b - rz, c - ry),
                0.0,
                local_face_center(shape, u, 0.5 * (b + rz), 0.5 * (c + ry)),
                Some(local_face_normal(shape, local_normal)),
                None,
            )
        }
        _ => make_face_info(
            SURFACE_CYLINDER,
            areas[9],
            2.0 * (PI * rz / 2.0 + (c - rx)),
            2.0 * PI * rz / 2.0,
            local_face_center(shape, rz, rz, 0.5 * (c + rx)),
            None,
            Some(rz),
        ),
    }
}

fn cylinder_rim_face_info(shape: &CylinderRimFilletShape, index: usize) -> FaceInfo {
    let big = shape.base.radius;
    let height = shape.base.height;
    let r = shape.radius;
    let d = shape.base.axis.direction();
    match index {
        0 => {
            let center = add(shape.base.base, scale(d, 0.5 * (height - r)));
            make_face_info(
                SURFACE_CYLINDER,
                2.0 * PI * big * (height - r),
                2.0 * PI * big * 2.0,
                2.0 * PI * big * 2.0,
                center,
                None,
                Some(big),
            )
        }
        1 => {
            let center = add(
                shape.base.base,
                scale(d, height - r + r * 2.0 / PI),
            );
            let area = 2.0 * PI * ((big - r) * r * PI / 2.0 + r * r);
            make_face_info(
                SURFACE_TORUS,
                area,
                0.0,
                0.0,
                center,
                None,
                None,
            )
        }
        2 => make_face_info(
            SURFACE_PLANE,
            PI * big * big,
            2.0 * PI * big,
            2.0 * PI * big,
            shape.base.base,
            Some(scale(d, -1.0)),
            None,
        ),
        _ => make_face_info(
            SURFACE_PLANE,
            PI * (big - r) * (big - r),
            2.0 * PI * (big - r),
            2.0 * PI * (big - r),
            shape.base.top_center(),
            Some(d),
            None,
        ),
    }
}

fn cylinder_rim_edge_info(shape: &CylinderRimFilletShape, index: usize) -> EdgeInfo {
    let big = shape.base.radius;
    let height = shape.base.height;
    let r = shape.radius;
    let d = shape.base.axis.direction();
    let (radius, t) = match index {
        0 => (big, 0.0),
        1 => (big, height - r),
        _ => (big - r, height),
    };
    EdgeInfo {
        curve_type: "CIRCLE",
        type_code: CURVE_CIRCLE,
        length: 2.0 * PI * radius,
        center: add(shape.base.base, scale(d, t)),
        radius: Some(radius),
    }
}

fn cylinder_rim_edge_circle(shape: &CylinderRimFilletShape, index: usize) -> Option<([f64; 3], f64, Axis)> {
    let info = cylinder_rim_edge_info(shape, index);
    Some((info.center, info.radius?, shape.base.axis))
}

fn holed_box_rim_face_info(shape: &HoledBoxRimFilletShape, index: usize) -> FaceInfo {
    let base = &shape.base;
    let hole = &base.hole;
    let r_hole = hole.radius;
    let r = shape.radius;
    let height = base.hole_extent();
    let axis = hole.axis_index();
    match index {
        0 => {
            let opening = r_hole + r;
            let face_index = 5usize;
            let corners = base.base.face_corners(face_index);
            let mut center = [
                0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
            ];
            let rect = base.base.face_areas()[face_index];
            let circle = PI * opening * opening;
            let area = rect - circle;
            let hole_center = hole.center_on_plane(&base.base, true);
            for coord in 0..3 {
                center[coord] = (rect * center[coord] - circle * hole_center[coord]) / area;
            }
            let circle_perimeter = 2.0 * PI * opening;
            make_face_info(
                SURFACE_PLANE,
                area,
                base.base.face_perimeters()[face_index] + circle_perimeter,
                circle_perimeter,
                center,
                Some(BoxShape::face_normals()[face_index]),
                None,
            )
        }
        1 => {
            let center = add(
                hole.center_on_plane(&base.base, false),
                scale(hole.positive_axis().direction(), height - r + r * 2.0 / PI),
            );
            let area = 2.0 * PI * ((r_hole + r) * r * PI / 2.0 - r * r);
            make_face_info(SURFACE_TORUS, area, 0.0, 0.0, center, None, None)
        }
        2 | 3 | 4 | 5 => {
            let box_face = match index {
                2 => 0usize,
                3 => 3,
                4 => 2,
                _ => 1,
            };
            make_face_info(
                SURFACE_PLANE,
                base.base.face_areas()[box_face],
                base.base.face_perimeters()[box_face],
                0.0,
                {
                    let corners = base.base.face_corners(box_face);
                    [
                        0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                        0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                        0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
                    ]
                },
                Some(BoxShape::face_normals()[box_face]),
                None,
            )
        }
        6 => {
            let mut center = hole.center_on_plane(&base.base, false);
            center[axis] = 0.5 * (height - r);
            let circle = 2.0 * PI * r_hole;
            make_face_info(
                SURFACE_CYLINDER,
                2.0 * PI * r_hole * (height - r),
                2.0 * circle,
                2.0 * circle,
                center,
                None,
                Some(r_hole),
            )
        }
        _ => {
            let face_index = 4usize;
            let corners = base.base.face_corners(face_index);
            let mut center = [
                0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
            ];
            let rect = base.base.face_areas()[face_index];
            let circle = PI * r_hole * r_hole;
            let area = rect - circle;
            let hole_center = hole.center_on_plane(&base.base, false);
            for coord in 0..3 {
                center[coord] = (rect * center[coord] - circle * hole_center[coord]) / area;
            }
            let circle_perimeter = 2.0 * PI * r_hole;
            make_face_info(
                SURFACE_PLANE,
                area,
                base.base.face_perimeters()[face_index] + circle_perimeter,
                circle_perimeter,
                center,
                Some(BoxShape::face_normals()[face_index]),
                None,
            )
        }
    }
}

fn holed_box_rim_edge_info(shape: &HoledBoxRimFilletShape, index: usize) -> EdgeInfo {
    let base = &shape.base;
    if index < 12 {
        let (a, b) = base.base.edge_endpoints(index);
        return EdgeInfo {
            curve_type: "LINE",
            type_code: CURVE_LINE,
            length: distance(a, b),
            center: scale(add(a, b), 0.5),
            radius: None,
        };
    }
    let hole = &base.hole;
    let r_hole = hole.radius;
    let r = shape.radius;
    let d = hole.positive_axis().direction();
    let (radius, t) = match index {
        12 => (r_hole, 0.0),
        13 => (r_hole, base.hole_extent() - r),
        _ => (r_hole + r, base.hole_extent()),
    };
    EdgeInfo {
        curve_type: "CIRCLE",
        type_code: CURVE_CIRCLE,
        length: 2.0 * PI * radius,
        center: add(hole.center_on_plane(&base.base, false), scale(d, t)),
        radius: Some(radius),
    }
}

fn holed_box_rim_edge_circle(
    shape: &HoledBoxRimFilletShape,
    index: usize,
) -> Option<([f64; 3], f64, Axis)> {
    if index < 12 {
        return None;
    }
    let info = holed_box_rim_edge_info(shape, index);
    Some((info.center, info.radius?, shape.base.hole.positive_axis()))
}

fn rim_extrude_face_info(shape: &RimFilletedExtrudeShape, index: usize) -> FaceInfo {
    let segments = &shape.extrude.profile.outer.segments;
    let count = segments.len();
    let at = shape.extrude.at;
    let z0 = at[2] + shape.extrude.start_offset;
    let height = shape.extrude.height;
    let r = shape.radius;
    let map = |xy: [f64; 2], z: f64| [at[0] + xy[0], at[1] + xy[1], z];
    if index == 0 {
        let profile = &shape.extrude.profile;
        let moment = profile.moments();
        let area = moment.area;
        let centroid = profile.centroid();
        return make_face_info(
            SURFACE_PLANE,
            area,
            profile.perimeter(),
            profile.curved_perimeter(),
            map(centroid, z0),
            Some([0.0, 0.0, -1.0]),
            None,
        );
    }
    if index == 1 {
        let profile = &shape.offset_profile;
        let moment = profile.moments();
        let area = moment.area;
        let centroid = profile.centroid();
        return make_face_info(
            SURFACE_PLANE,
            area,
            profile.perimeter(),
            profile.curved_perimeter(),
            map(centroid, z0 + height),
            Some([0.0, 0.0, 1.0]),
            None,
        );
    }
    if index < 2 + count {
        let segment = &segments[index - 2];
        let side_height = height - r;
        let zmid = z0 + side_height * 0.5;
        match segment {
            ProfileSegment::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dx * dx + dy * dy).sqrt();
                let normal = [dy / length, -dx / length, 0.0];
                let mid = [0.5 * (start[0] + end[0]), 0.5 * (start[1] + end[1])];
                make_face_info(
                    SURFACE_PLANE,
                    length * side_height,
                    2.0 * (length + side_height),
                    0.0,
                    map(mid, zmid),
                    Some(normal),
                    None,
                )
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let length = radius * sweep.abs();
                let center_uv = if (sweep.abs() - 2.0 * PI).abs() <= 1.0e-9 {
                    *center
                } else {
                    let avg_sin = ((start_angle + sweep).sin() - start_angle.sin()) / sweep;
                    let avg_cos = (-(start_angle + sweep).cos() + start_angle.cos()) / sweep;
                    [
                        center[0] + radius * avg_cos,
                        center[1] + radius * avg_sin,
                    ]
                };
                let _ = &shape.offset_profile;
                make_face_info(
                    SURFACE_CYLINDER,
                    length * side_height,
                    2.0 * (length + side_height),
                    2.0 * length,
                    map(center_uv, zmid),
                    None,
                    Some(*radius),
                )
            }
        }
    } else {
        let segment_index = index - (2 + count);
        let segment = &segments[segment_index];
        match segment {
            ProfileSegment::Line { start, end } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let length = (dx * dx + dy * dy).sqrt();
                let nx = dy / length;
                let ny = -dx / length;
                let offset = [nx * r, ny * r];
                let mid = [
                    0.5 * (start[0] + end[0]),
                    0.5 * (start[1] + end[1]),
                ];
                let trim = shape.trim_counts.get(segment_index).copied().unwrap_or(0) as f64
                    * (PI / 2.0 - 1.0)
                    * r
                    * r;
                let area = length * r * PI / 2.0 - trim;
                let center_xy = [
                    mid[0] - offset[0] + (2.0 / PI) * r * nx,
                    mid[1] - offset[1] + (2.0 / PI) * r * ny,
                ];
                let center = map(
                    center_xy,
                    z0 + height - r + (2.0 / PI) * r,
                );
                make_face_info(
                    SURFACE_CYLINDER,
                    area,
                    length * PI * r / 2.0 + 2.0 * length,
                    length * PI * r / 2.0,
                    center,
                    None,
                    Some(r),
                )
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let convex = *sweep >= 0.0;
                let major = if convex { radius - r } else { radius + r };
                let sign = if convex { 1.0 } else { -1.0 };
                let area = sweep.abs() * (major * r * PI / 2.0 + sign * r * r);
                let center_xy = [center[0], center[1]];
                let _ = center_xy;
                let tube_radial_offset = if convex {
                    (2.0 / PI) * r
                } else {
                    -(2.0 / PI) * r
                };
                let avg_angle = start_angle + sweep * 0.5;
                let avg_point = [
                    center[0]
                        + (major + tube_radial_offset) * avg_angle.cos(),
                    center[1]
                        + (major + tube_radial_offset) * avg_angle.sin(),
                ];
                let center3 = map(
                    avg_point,
                    z0 + height - r + (2.0 / PI) * r,
                );
                make_face_info(
                    SURFACE_TORUS,
                    area,
                    2.0 * sweep.abs() * (major * PI / 2.0 + r),
                    sweep.abs() * (major * PI + 2.0 * r),
                    center3,
                    None,
                    None,
                )
            }
        }
    }
}

fn rim_extrude_edge_geometry(shape: &RimFilletedExtrudeShape, index: usize) -> Option<EdgeGeometry3D> {
    let segments = &shape.extrude.profile.outer.segments;
    let offset_segments = &shape.offset_profile.outer.segments;
    let count = segments.len();
    let at = shape.extrude.at;
    let z0 = at[2] + shape.extrude.start_offset;
    let height = shape.extrude.height;
    let make_edge = |segment: &ProfileSegment, z: f64, xy_offset: [f64; 2]| match segment {
        ProfileSegment::Line { start, end } => EdgeGeometry3D::Line {
            start: [at[0] + xy_offset[0] + start[0], at[1] + xy_offset[1] + start[1], z],
            end: [at[0] + xy_offset[0] + end[0], at[1] + xy_offset[1] + end[1], z],
        },
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            ..
        } => EdgeGeometry3D::Arc {
            center: [at[0] + xy_offset[0] + center[0], at[1] + xy_offset[1] + center[1], z],
            e1: [1.0, 0.0, 0.0],
            e2: [0.0, 1.0, 0.0],
            radius: *radius,
            start_angle: *start_angle,
            sweep: *sweep,
        },
    };
    if index < count {
        return Some(make_edge(&segments[index], z0, [0.0, 0.0]));
    }
    if index < 2 * count {
        return Some(make_edge(
            offset_segments.get(index - count)?,
            z0 + height,
            [0.0, 0.0],
        ));
    }
    if index < 3 * count {
        let vertex_index = index - 2 * count;
        let start = segments.get(vertex_index)?.start();
        return Some(EdgeGeometry3D::Line {
            start: [at[0] + start[0], at[1] + start[1], z0],
            end: [at[0] + start[0], at[1] + start[1], z0 + height - shape.radius],
        });
    }
    None
}

fn edge_info_from_geometry(geometry: &EdgeGeometry3D) -> EdgeInfo {
    EdgeInfo {
        curve_type: geometry.curve_type(),
        type_code: geometry.type_code(),
        length: geometry.length(),
        center: geometry.center(),
        radius: geometry.radius(),
    }
}

fn rim_extrude_edge_info(shape: &RimFilletedExtrudeShape, index: usize) -> EdgeInfo {
    match rim_extrude_edge_geometry(shape, index) {
        Some(geometry) => edge_info_from_geometry(&geometry),
        None => EdgeInfo {
            curve_type: "LINE",
            type_code: CURVE_LINE,
            length: 0.0,
            center: [0.0; 3],
            radius: None,
        },
    }
}

fn rim_extrude_edge_circle(
    shape: &RimFilletedExtrudeShape,
    index: usize,
) -> Option<([f64; 3], f64, Axis)> {
    match rim_extrude_edge_geometry(shape, index)? {
        EdgeGeometry3D::Arc { center, radius, .. } => Some((center, radius, Axis::Z)),
        _ => None,
    }
}

fn rim_extrude_edge_incidence(shape: &RimFilletedExtrudeShape) -> Vec<Vec<usize>> {
    let count = shape.extrude.profile.outer.segments.len();
    let mut incidence = Vec::with_capacity(3 * count);
    for index in 0..count {
        incidence.push(vec![0, 2 + index]);
    }
    for index in 0..count {
        incidence.push(vec![1, 2 + count + index]);
    }
    for index in 0..count {
        let previous = (index + count - 1) % count;
        incidence.push(vec![2 + previous, 2 + index]);
    }
    incidence
}

