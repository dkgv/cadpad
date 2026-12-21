//! Finishes on prismatic B-rep solids.
//!
//! * Fillets of edges parallel to the axis of a solid that is a straight
//!   prism (two planar caps, every other face a wall parallel to the axis
//!   spanning the whole height): the cross-section is filleted in 2D and the
//!   prism rebuilt exactly, so no boolean meets the tangent blend.
//! * Chamfers of whole cap rim loops of any solid whose walls run parallel to
//!   the axis near that cap: the solid is cut by an exact envelope (a band
//!   between the rim loop offset outward and the 45 degree chamfer surface,
//!   reaching past the cap), which crosses the walls and the cap transversally.
//!
//! Loops are lines and arcs in the section frame of a principal axis; a loop
//! runs with the material on its left (outer loops counter-clockwise, holes
//! clockwise).

use crate::WorkerError;
use crate::brep::BrepShape;
use crate::finish::SelectedEdge;
use crate::geometry::Mat3;
use crate::primitives::{Axis, Shape};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use cadpad_kernel::geom::SurfaceGeom;
use std::f64::consts::{PI, TAU};

/// Distance within which section points and loop joints coincide.
const JOIN_TOLERANCE: f64 = 1.0e-5;
/// Largest deviation of a direction from a principal axis.
const AXIS_TOLERANCE: f64 = 1.0e-9;
/// Largest sine of the angle between tangents at a smooth joint.
const TANGENT_TOLERANCE: f64 = 1.0e-7;
/// Height agreement of caps and wall extents.
const HEIGHT_TOLERANCE: f64 = 1.0e-6;

#[derive(Clone, Copy)]
struct Frame {
    axis: Axis,
    index: usize,
    u: [f64; 3],
    v: [f64; 3],
    d: [f64; 3],
}

impl Frame {
    /// The section frame of the principal axis along `direction`, matching
    /// [`ExtrudeShape::frame`] for the positive axes.
    fn along(direction: [f64; 3]) -> Option<Self> {
        let length = dot(direction, direction).sqrt();
        if !(length > 0.0) {
            return None;
        }
        let index = (0..3).find(|&i| (direction[i].abs() / length - 1.0).abs() <= AXIS_TOLERANCE)?;
        let (axis, u, v, d) = match index {
            0 => (Axis::X, [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
            1 => (Axis::Y, [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
            _ => (Axis::Z, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        };
        Some(Self { axis, index, u, v, d })
    }

    fn project(&self, p: [f64; 3]) -> [f64; 2] {
        [dot(p, self.u), dot(p, self.v)]
    }

    fn height(&self, p: [f64; 3]) -> f64 {
        dot(p, self.d)
    }

    fn is_axial(&self, direction: [f64; 3]) -> bool {
        let length = dot(direction, direction).sqrt();
        length > 0.0 && (dot(direction, self.d).abs() / length - 1.0).abs() <= AXIS_TOLERANCE
    }

    fn is_transverse(&self, direction: [f64; 3]) -> bool {
        let length = dot(direction, direction).sqrt();
        length > 0.0 && dot(direction, self.d).abs() / length <= AXIS_TOLERANCE
    }
}

/// How a face of the solid sits relative to the frame axis.
enum FaceKind {
    /// Plane across the axis at a height.
    Cap(f64),
    /// Plane or cylinder parallel to the axis.
    Wall,
    Other,
}

fn face_kind(brep: &BrepShape, frame: &Frame, face: usize) -> FaceKind {
    match brep.face_surface(face) {
        Some(SurfaceGeom::Plane(plane)) => {
            let normal = vec3(plane.normal.as_vector());
            if frame.is_axial(normal) {
                FaceKind::Cap(frame.height(pt(plane.origin)))
            } else if frame.is_transverse(normal) {
                FaceKind::Wall
            } else {
                FaceKind::Other
            }
        }
        Some(SurfaceGeom::Cylinder(cylinder)) if frame.is_axial(vec3(cylinder.axis.as_vector())) => {
            FaceKind::Wall
        }
        _ => FaceKind::Other,
    }
}

/// Extent of face `face` along the frame axis.
fn face_heights(brep: &BrepShape, frame: &Frame, face: usize) -> (f64, f64) {
    let bounds = brep.face_rotated_bounds(face, Mat3::IDENTITY);
    (bounds.min[frame.index], bounds.max[frame.index])
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

/// Edge `edge` as a section segment, with its height; `None` unless it is a
/// line or arc lying across the axis.
fn section_segment(brep: &BrepShape, frame: &Frame, edge: usize) -> Option<(ProfileSegment, f64)> {
    match brep.edge_geometry(edge)? {
        EdgeGeometry3D::Line { start, end } => {
            let height = frame.height(start);
            if (frame.height(end) - height).abs() > HEIGHT_TOLERANCE {
                return None;
            }
            Some((
                ProfileSegment::Line {
                    start: frame.project(start),
                    end: frame.project(end),
                },
                height,
            ))
        }
        EdgeGeometry3D::Arc {
            center,
            e1,
            e2,
            radius,
            start_angle,
            sweep,
        } => {
            if !(frame.is_transverse(e1) && frame.is_transverse(e2)) {
                return None;
            }
            let a1 = frame.project(e1);
            let a2 = frame.project(e2);
            let turn = if cross2(a1, a2) > 0.0 { 1.0 } else { -1.0 };
            let base = a1[1].atan2(a1[0]);
            Some((
                arc(frame.project(center), radius, base + turn * start_angle, turn * sweep),
                frame.height(center),
            ))
        }
    }
}

fn arc(center: [f64; 2], radius: f64, start_angle: f64, sweep: f64) -> ProfileSegment {
    let point = |angle: f64| [center[0] + radius * angle.cos(), center[1] + radius * angle.sin()];
    ProfileSegment::Arc {
        center,
        radius,
        start_angle,
        sweep,
        start: point(start_angle),
        end: point(start_angle + sweep),
    }
}

fn reversed(segment: &ProfileSegment) -> ProfileSegment {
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
            ..
        } => arc(*center, *radius, start_angle + sweep, -sweep),
    }
}

fn reverse_loop(segments: &[ProfileSegment]) -> Vec<ProfileSegment> {
    segments.iter().rev().map(reversed).collect()
}

/// A section loop and the edge each of its segments came from.
struct SectionLoop {
    segments: Vec<ProfileSegment>,
    edges: Vec<usize>,
}

/// Chain section segments into closed loops; `None` if they do not close.
fn chain_loops(mut pending: Vec<(ProfileSegment, usize)>) -> Option<Vec<SectionLoop>> {
    let mut loops = Vec::new();
    while !pending.is_empty() {
        let (first, first_edge) = pending.remove(0);
        if first.is_full_circle() {
            loops.push(SectionLoop {
                segments: vec![first],
                edges: vec![first_edge],
            });
            continue;
        }
        let start = first.start();
        let mut segments = vec![first];
        let mut edges = vec![first_edge];
        loop {
            let tail = segments.last()?.end();
            if distance2(tail, start) <= JOIN_TOLERANCE && segments.len() > 1 {
                break;
            }
            let next = pending.iter().position(|(segment, _)| {
                distance2(segment.start(), tail) <= JOIN_TOLERANCE
                    || distance2(segment.end(), tail) <= JOIN_TOLERANCE
            })?;
            let (segment, edge) = pending.remove(next);
            if distance2(segment.start(), tail) <= JOIN_TOLERANCE {
                segments.push(segment);
            } else {
                segments.push(reversed(&segment));
            }
            edges.push(edge);
        }
        snap_joints(&mut segments);
        loops.push(SectionLoop { segments, edges });
    }
    Some(loops)
}

/// Make consecutive segments share exact joint points: a line end moves onto
/// the neighbouring arc's end (arcs are defined by their angles).
fn snap_joints(segments: &mut [ProfileSegment]) {
    let count = segments.len();
    for index in 0..count {
        let next = (index + 1) % count;
        let point = match (&segments[index], &segments[next]) {
            (ProfileSegment::Arc { end, .. }, _) => *end,
            (_, ProfileSegment::Arc { start, .. }) => *start,
            (ProfileSegment::Line { end, .. }, ProfileSegment::Line { start, .. }) => {
                [0.5 * (end[0] + start[0]), 0.5 * (end[1] + start[1])]
            }
        };
        if let ProfileSegment::Line { end, .. } = &mut segments[index] {
            *end = point;
        }
        if let ProfileSegment::Line { start, .. } = &mut segments[next] {
            *start = point;
        }
    }
}

fn signed_area(segments: &[ProfileSegment]) -> f64 {
    let mut twice = 0.0;
    for segment in segments {
        match segment {
            ProfileSegment::Line { start, end } => twice += cross2(*start, *end),
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let (a0, a1) = (*start_angle, start_angle + sweep);
                twice += radius * radius * sweep
                    + radius * center[0] * (a1.sin() - a0.sin())
                    - radius * center[1] * (a1.cos() - a0.cos());
            }
        }
    }
    0.5 * twice
}

/// Orient loops with the material on the left: the largest is the outer loop
/// (counter-clockwise), every other a hole (clockwise). The outer loop comes
/// first.
fn orient_loops(mut loops: Vec<SectionLoop>) -> Vec<SectionLoop> {
    loops.sort_by(|a, b| {
        signed_area(&b.segments)
            .abs()
            .total_cmp(&signed_area(&a.segments).abs())
    });
    for (index, section) in loops.iter_mut().enumerate() {
        let area = signed_area(&section.segments);
        if (index == 0) != (area > 0.0) {
            section.segments = reverse_loop(&section.segments);
            section.edges.reverse();
        }
    }
    loops
}

/// The section loops bounded by `edges` at one height.
fn section_loops(
    brep: &BrepShape,
    frame: &Frame,
    edges: &[usize],
) -> Option<(f64, Vec<SectionLoop>)> {
    let mut height = None::<f64>;
    let mut segments = Vec::with_capacity(edges.len());
    for &edge in edges {
        let (segment, s) = section_segment(brep, frame, edge)?;
        if height.is_some_and(|h| (h - s).abs() > HEIGHT_TOLERANCE) {
            return None;
        }
        height.get_or_insert(s);
        segments.push((segment, edge));
    }
    Some((height?, orient_loops(chain_loops(segments)?)))
}

// ---------------------------------------------------------------------------
// 2D curve helpers
// ---------------------------------------------------------------------------

/// Unit tangent of `segment` at its start (`at_end == false`) or end.
fn tangent(segment: &ProfileSegment, at_end: bool) -> [f64; 2] {
    match segment {
        ProfileSegment::Line { start, end } => normalize2([end[0] - start[0], end[1] - start[1]]),
        ProfileSegment::Arc {
            start_angle, sweep, ..
        } => {
            let angle = if at_end { start_angle + sweep } else { *start_angle };
            let turn = sweep.signum();
            [-turn * angle.sin(), turn * angle.cos()]
        }
    }
}

/// Position of `point` along `segment` as a fraction in `[0, 1]`, if the
/// point lies on the segment's carrier and within its span.
fn fraction_on(segment: &ProfileSegment, point: [f64; 2]) -> Option<f64> {
    match segment {
        ProfileSegment::Line { start, end } => {
            let d = [end[0] - start[0], end[1] - start[1]];
            let length2 = d[0] * d[0] + d[1] * d[1];
            let t = ((point[0] - start[0]) * d[0] + (point[1] - start[1]) * d[1]) / length2;
            (-1.0e-9..=1.0 + 1.0e-9).contains(&t).then_some(t.clamp(0.0, 1.0))
        }
        ProfileSegment::Arc {
            center,
            start_angle,
            sweep,
            ..
        } => {
            let angle = (point[1] - center[1]).atan2(point[0] - center[0]);
            let mut travelled = (sweep.signum() * (angle - start_angle)).rem_euclid(TAU);
            if travelled > TAU - 1.0e-9 {
                travelled = 0.0;
            }
            let t = travelled / sweep.abs();
            (t <= 1.0 + 1.0e-9).then_some(t.min(1.0))
        }
    }
}

/// The segment's carrier offset `delta` to the left of travel.
#[derive(Clone, Copy)]
enum Carrier {
    Line { point: [f64; 2], direction: [f64; 2] },
    Circle { center: [f64; 2], radius: f64 },
}

fn carrier(segment: &ProfileSegment, delta: f64) -> Option<Carrier> {
    match segment {
        ProfileSegment::Line { start, end } => {
            let direction = normalize2([end[0] - start[0], end[1] - start[1]]);
            let left = [-direction[1], direction[0]];
            Some(Carrier::Line {
                point: [start[0] + delta * left[0], start[1] + delta * left[1]],
                direction,
            })
        }
        ProfileSegment::Arc {
            center,
            radius,
            sweep,
            ..
        } => {
            let radius = radius - sweep.signum() * delta;
            (radius > 1.0e-9).then_some(Carrier::Circle {
                center: *center,
                radius,
            })
        }
    }
}

fn foot(carrier: Carrier, point: [f64; 2]) -> [f64; 2] {
    match carrier {
        Carrier::Line { point: origin, direction } => {
            let t = (point[0] - origin[0]) * direction[0] + (point[1] - origin[1]) * direction[1];
            [origin[0] + t * direction[0], origin[1] + t * direction[1]]
        }
        Carrier::Circle { center, radius } => {
            let d = normalize2([point[0] - center[0], point[1] - center[1]]);
            [center[0] + radius * d[0], center[1] + radius * d[1]]
        }
    }
}

fn intersections(a: Carrier, b: Carrier) -> Vec<[f64; 2]> {
    match (a, b) {
        (Carrier::Line { point: p, direction: r }, Carrier::Line { point: q, direction: s }) => {
            let denominator = cross2(r, s);
            if denominator.abs() <= 1.0e-12 {
                return Vec::new();
            }
            let t = cross2([q[0] - p[0], q[1] - p[1]], s) / denominator;
            vec![[p[0] + t * r[0], p[1] + t * r[1]]]
        }
        (Carrier::Line { point, direction }, Carrier::Circle { center, radius })
        | (Carrier::Circle { center, radius }, Carrier::Line { point, direction }) => {
            let f = [point[0] - center[0], point[1] - center[1]];
            let b = f[0] * direction[0] + f[1] * direction[1];
            let c = f[0] * f[0] + f[1] * f[1] - radius * radius;
            let discriminant = b * b - c;
            if discriminant < -1.0e-12 {
                return Vec::new();
            }
            let root = discriminant.max(0.0).sqrt();
            [-b - root, -b + root]
                .into_iter()
                .map(|t| [point[0] + t * direction[0], point[1] + t * direction[1]])
                .collect()
        }
        (
            Carrier::Circle { center: c0, radius: r0 },
            Carrier::Circle { center: c1, radius: r1 },
        ) => {
            let d = [c1[0] - c0[0], c1[1] - c0[1]];
            let distance = (d[0] * d[0] + d[1] * d[1]).sqrt();
            if distance <= 1.0e-12 {
                return Vec::new();
            }
            let along = (r0 * r0 - r1 * r1 + distance * distance) / (2.0 * distance);
            let h2 = r0 * r0 - along * along;
            if h2 < -1.0e-12 {
                return Vec::new();
            }
            let h = h2.max(0.0).sqrt();
            let e = [d[0] / distance, d[1] / distance];
            let base = [c0[0] + along * e[0], c0[1] + along * e[1]];
            vec![
                [base[0] - h * e[1], base[1] + h * e[0]],
                [base[0] + h * e[1], base[1] - h * e[0]],
            ]
        }
    }
}

/// `segment` with its end moved to `point` (on its carrier).
fn trim_end(segment: &ProfileSegment, point: [f64; 2]) -> ProfileSegment {
    match segment {
        ProfileSegment::Line { start, .. } => ProfileSegment::Line {
            start: *start,
            end: point,
        },
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            ..
        } => {
            let angle = (point[1] - center[1]).atan2(point[0] - center[0]);
            let turn = sweep.signum();
            let travelled = (turn * (angle - start_angle)).rem_euclid(TAU);
            arc(*center, *radius, *start_angle, turn * travelled)
        }
    }
}

/// `segment` with its start moved to `point` (on its carrier).
fn trim_start(segment: &ProfileSegment, point: [f64; 2]) -> ProfileSegment {
    reversed(&trim_end(&reversed(segment), point))
}

// ---------------------------------------------------------------------------
// Fillet
// ---------------------------------------------------------------------------

/// Round the corner where `segments[index]` ends with radius `radius`.
fn fillet_corner(
    segments: &mut Vec<ProfileSegment>,
    index: usize,
    radius: f64,
    feature_id: &str,
) -> Result<(), WorkerError> {
    let count = segments.len();
    let next = (index + 1) % count;
    let (a, b) = (segments[index].clone(), segments[next].clone());
    let corner = a.end();
    let (ta, tb) = (tangent(&a, true), tangent(&b, false));
    let turn = cross2(ta, tb);
    if turn.abs() <= TANGENT_TOLERANCE && dot2(ta, tb) > 0.0 {
        return Err(fillet_error(feature_id, radius, "the selected edge joins two tangent faces"));
    }
    // A convex corner (left turn: material on the left) rounds inside the
    // material, a concave one inside the void.
    let delta = if turn > 0.0 { radius } else { -radius };
    let (Some(ca), Some(cb)) = (carrier(&a, delta), carrier(&b, delta)) else {
        return Err(fillet_error(feature_id, radius, "the radius exceeds an adjacent arc's radius"));
    };
    let (Some(base_a), Some(base_b)) = (carrier(&a, 0.0), carrier(&b, 0.0)) else {
        return Err(fillet_error(feature_id, radius, "a profile arc is degenerate"));
    };
    let mut best: Option<([f64; 2], [f64; 2], [f64; 2], f64)> = None;
    for center in intersections(ca, cb) {
        let (t1, t2) = (foot(base_a, center), foot(base_b, center));
        let (Some(fa), Some(fb)) = (fraction_on(&a, t1), fraction_on(&b, t2)) else {
            continue;
        };
        if fa <= 1.0e-9 || fb >= 1.0 - 1.0e-9 {
            continue;
        }
        let gap = distance2(center, corner);
        if best.is_none_or(|(_, _, _, current)| gap < current) {
            best = Some((center, t1, t2, gap));
        }
    }
    let Some((center, t1, t2, _)) = best else {
        return Err(fillet_error(
            feature_id,
            radius,
            "the fillet does not fit between the adjacent faces",
        ));
    };
    let phi1 = (t1[1] - center[1]).atan2(t1[0] - center[0]);
    let phi2 = (t2[1] - center[1]).atan2(t2[0] - center[0]);
    let sweep = if turn > 0.0 {
        (phi2 - phi1).rem_euclid(TAU)
    } else {
        -(phi1 - phi2).rem_euclid(TAU)
    };
    if !(sweep.abs() > 1.0e-9 && sweep.abs() < PI + 1.0e-9) {
        return Err(fillet_error(feature_id, radius, "the fillet arc is degenerate"));
    }
    let mut blend = arc(center, radius, phi1, sweep);
    // Share the exact tangent points with the trimmed neighbours.
    if let ProfileSegment::Arc { start, end, .. } = &mut blend {
        *start = t1;
        *end = t2;
    }
    segments[index] = trim_end(&a, t1);
    segments[next] = trim_start(&b, t2);
    segments.insert(index + 1, blend);
    snap_joints(segments);
    Ok(())
}

/// Whether two consecutive segments run on one line or one circle in the
/// same direction.
fn same_carrier(a: &ProfileSegment, b: &ProfileSegment) -> bool {
    let (ta, tb) = (tangent(a, true), tangent(b, false));
    if cross2(ta, tb).abs() > TANGENT_TOLERANCE || dot2(ta, tb) <= 0.0 {
        return false;
    }
    match (a, b) {
        (ProfileSegment::Line { .. }, ProfileSegment::Line { .. }) => true,
        (
            ProfileSegment::Arc {
                center: ca,
                radius: ra,
                ..
            },
            ProfileSegment::Arc {
                center: cb,
                radius: rb,
                ..
            },
        ) => distance2(*ca, *cb) <= JOIN_TOLERANCE && (ra - rb).abs() <= JOIN_TOLERANCE,
        _ => false,
    }
}

fn fillet_error(feature_id: &str, radius: f64, reason: &str) -> WorkerError {
    WorkerError::new(
        "FILLET_RADIUS_TOO_LARGE",
        format!(
            "Feature `{feature_id}` (fillet) failed [params: radius={radius}]: fillet could not be built: {reason}; no fillet radius was substituted"
        ),
    )
    .feature(feature_id)
    .with_param("radius")
}

/// Fillet edges parallel to the axis of a straight prism by rebuilding it
/// from its filleted cross-section. `None` when the solid or the selection
/// is not of that form.
pub(crate) fn prism_fillet(
    brep: &BrepShape,
    selected: &[SelectedEdge],
    radius: f64,
    feature_id: &str,
) -> Option<Result<Shape, WorkerError>> {
    let (first_start, first_end) = brep.edge_line(selected.first()?.index)?;
    let frame = Frame::along(sub(first_end, first_start))?;
    if brep.solid_count() != 1 {
        return None;
    }
    let mut caps: Vec<(usize, f64)> = Vec::new();
    let mut walls = Vec::new();
    for face in 0..brep.face_count() {
        match face_kind(brep, &frame, face) {
            FaceKind::Cap(s) => caps.push((face, s)),
            FaceKind::Wall => walls.push(face),
            FaceKind::Other => return None,
        }
    }
    let [(cap_a, s_a), (_, s_b)] = caps.as_slice() else {
        return None;
    };
    let (s0, s1) = (s_a.min(*s_b), s_a.max(*s_b));
    if !(s1 - s0 > HEIGHT_TOLERANCE) {
        return None;
    }
    for &wall in &walls {
        let (lo, hi) = face_heights(brep, &frame, wall);
        if (lo - s0).abs() > HEIGHT_TOLERANCE || (hi - s1).abs() > HEIGHT_TOLERANCE {
            return None;
        }
    }
    let (_, sections) = section_loops(brep, &frame, brep.face_edge_indices(*cap_a))?;
    let mut loops: Vec<Vec<ProfileSegment>> =
        sections.into_iter().map(|section| section.segments).collect();
    for edge in selected {
        let (start, end) = brep.edge_line(edge.index)?;
        if !frame.is_axial(sub(end, start)) {
            return None;
        }
        let corner = frame.project(start);
        let value = edge.override_value.unwrap_or(radius);
        let found = loops.iter().enumerate().find_map(|(l, segments)| {
            segments
                .iter()
                .position(|segment| distance2(segment.end(), corner) <= JOIN_TOLERANCE)
                .map(|k| (l, k))
        });
        let (l, k) = found?;
        // A seam (one carrier on both sides) is no corner; "vertical" and
        // similar keyword selections include it.
        if same_carrier(&loops[l][k], &loops[l][(k + 1) % loops[l].len()]) {
            continue;
        }
        if let Err(error) = fillet_corner(&mut loops[l], k, value, feature_id) {
            return Some(Err(error));
        }
    }
    let mut loops = loops.into_iter().map(|segments| ProfileLoop { segments });
    let profile = Profile {
        outer: loops.next()?,
        holes: loops.collect(),
    };
    let mut extrude = ExtrudeShape::new(profile, [0.0; 3], frame.axis, s1 - s0, false, feature_id);
    extrude.start_offset = s0;
    debug_assert_eq!(extrude.frame(), (frame.u, frame.v, frame.d));
    Some(Ok(Shape::Extrude(extrude)))
}

// ---------------------------------------------------------------------------
// Chamfer
// ---------------------------------------------------------------------------

/// `segments` offset `delta` to the left of travel (into the material).
/// Joints touching an arc must be tangent; line-line corners are mitred.
fn offset_loop(segments: &[ProfileSegment], delta: f64) -> Option<Vec<ProfileSegment>> {
    let count = segments.len();
    let mut out = Vec::with_capacity(count);
    for segment in segments {
        out.push(match segment {
            ProfileSegment::Line { start, end } => {
                let direction = normalize2([end[0] - start[0], end[1] - start[1]]);
                let left = [-direction[1] * delta, direction[0] * delta];
                ProfileSegment::Line {
                    start: [start[0] + left[0], start[1] + left[1]],
                    end: [end[0] + left[0], end[1] + left[1]],
                }
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            } => {
                let radius = radius - sweep.signum() * delta;
                if !(radius > 1.0e-6) {
                    return None;
                }
                arc(*center, radius, *start_angle, *sweep)
            }
        });
    }
    if count > 1 {
        for index in 0..count {
            let next = (index + 1) % count;
            let (ta, tb) = (tangent(&segments[index], true), tangent(&segments[next], false));
            let smooth = cross2(ta, tb).abs() <= TANGENT_TOLERANCE && dot2(ta, tb) > 0.0;
            match (&out[index], &out[next]) {
                (ProfileSegment::Line { .. }, ProfileSegment::Line { .. }) if !smooth => {
                    let (Some(a), Some(b)) = (carrier(&out[index], 0.0), carrier(&out[next], 0.0))
                    else {
                        return None;
                    };
                    let point = *intersections(a, b).first()?;
                    if let ProfileSegment::Line { end, .. } = &mut out[index] {
                        *end = point;
                    }
                    if let ProfileSegment::Line { start, .. } = &mut out[next] {
                        *start = point;
                    }
                }
                _ if !smooth => return None,
                _ => {}
            }
        }
        snap_joints(&mut out);
    }
    // An offset that flips a line or collapses the loop is not a chamfer.
    for (before, after) in segments.iter().zip(&out) {
        if let (ProfileSegment::Line { .. }, ProfileSegment::Line { start, end }) = (before, after) {
            let direction = [end[0] - start[0], end[1] - start[1]];
            if dot2(direction, tangent(before, false)) <= 1.0e-9 {
                return None;
            }
        }
    }
    let area = signed_area(&out);
    (area.is_finite() && area.signum() == signed_area(segments).signum() && area.abs() > 1.0e-9)
        .then_some(out)
}

/// Chamfer whole rim loops of one planar cap of a solid whose walls run
/// parallel to the cap normal near it. `None` when the selection is not of
/// that form.
pub(crate) fn cap_chamfer(
    existing: &Shape,
    brep: &BrepShape,
    selected: &[SelectedEdge],
    distance: f64,
    feature_id: &str,
) -> Option<Result<Shape, WorkerError>> {
    if !(distance > 0.0) {
        return None;
    }
    if selected
        .iter()
        .any(|edge| edge.override_value.is_some_and(|value| (value - distance).abs() > 1.0e-9))
    {
        return None;
    }
    let incidence = brep.edge_face_incidence();
    // The cap: the planar face across an axis that bounds the first edge.
    let first = selected.first()?.index;
    let (frame, cap_faces, cap_height) = incidence.get(first)?.iter().find_map(|&face| {
        let Some(SurfaceGeom::Plane(plane)) = brep.face_surface(face) else {
            return None;
        };
        let frame = Frame::along(vec3(plane.normal.as_vector()))?;
        let height = frame.height(pt(plane.origin));
        let faces: Vec<usize> = (0..brep.face_count())
            .filter(|&f| {
                matches!(face_kind(brep, &frame, f), FaceKind::Cap(s) if (s - height).abs() <= HEIGHT_TOLERANCE)
            })
            .collect();
        Some((frame, faces, height))
    })?;
    let bounds = brep.rotated_bounds(Mat3::IDENTITY);
    let (low, high) = (bounds.min[frame.index], bounds.max[frame.index]);
    // +1 when the cap faces +axis (a top cap), -1 for a bottom cap.
    let side = if (cap_height - high).abs() <= HEIGHT_TOLERANCE {
        1.0
    } else if (cap_height - low).abs() <= HEIGHT_TOLERANCE {
        -1.0
    } else {
        return None;
    };
    let selected_set: std::collections::BTreeSet<usize> = selected.iter().map(|edge| edge.index).collect();
    let margin = 0.25 * distance;
    let mut chamfered = std::collections::BTreeSet::new();
    let mut rims = Vec::new();
    for &face in &cap_faces {
        let edges = brep.face_edge_indices(face).to_vec();
        let (_, loops) = section_loops(brep, &frame, &edges)?;
        for SectionLoop {
            segments,
            edges: loop_edges,
        } in loops
        {
            let chosen = loop_edges.iter().filter(|edge| selected_set.contains(edge)).count();
            if chosen == 0 {
                continue;
            }
            if chosen != loop_edges.len() {
                return None;
            }
            // Walls below the rim must run along the axis for the chamfer
            // depth and the envelope margin.
            for &edge in &loop_edges {
                for &face in incidence.get(edge)? {
                    if cap_faces.contains(&face) {
                        continue;
                    }
                    if !matches!(face_kind(brep, &frame, face), FaceKind::Wall) {
                        return None;
                    }
                    let (lo, hi) = face_heights(brep, &frame, face);
                    let depth = if side > 0.0 { cap_height - lo } else { hi - cap_height };
                    if depth < distance + margin + HEIGHT_TOLERANCE {
                        return None;
                    }
                }
                chamfered.insert(edge);
            }
            rims.push(segments);
        }
    }
    if chamfered != selected_set || rims.is_empty() {
        return None;
    }
    // Envelope per rim loop: from just outside the wall at the chamfer's
    // foot to past the cap, between the loop offset outward and the chamfer
    // surface (offset -margin at the foot, distance + margin past the cap).
    let foot = cap_height - side * (distance + margin);
    let past = cap_height + side * margin;
    let (s_lo, s_hi) = (foot.min(past), foot.max(past));
    let mut current = existing.clone();
    let too_large = || {
        Some(Err(WorkerError::new(
            "CHAMFER_DISTANCE_TOO_LARGE",
            format!(
                "Feature `{feature_id}` (chamfer) failed: a {distance} mm chamfer does not fit the selected rim; no distance was substituted"
            ),
        )
        .feature(feature_id)
        .with_param("distance")))
    };
    let (delta_lo, delta_hi) = if side > 0.0 {
        (-margin, distance + margin)
    } else {
        (distance + margin, -margin)
    };
    let cut = |current: &Shape, tool: BrepShape| {
        crate::brep::brep_boolean(
            current,
            &Shape::Brep(Box::new(tool)),
            cadpad_kernel::boolean::BooleanOp::Cut,
            feature_id,
        )
    };
    for rim in rims {
        let joints = rim_joints(&rim);
        if joints.contains(&Joint::Concave) {
            return None;
        }
        if joints.contains(&Joint::Convex) {
            // At a convex corner the chamfered solid is the solid inside
            // both segments' chamfer surfaces, so each smooth run is cut by
            // its own wedge, reaching past its sharp ends.
            let reach = distance + 2.0 * margin;
            for chain in smooth_chains(&rim, &joints) {
                let Some(tool) = chain_wedge(&chain, reach, -2.0 * margin, delta_lo, delta_hi)
                    .and_then(|loop_pair| {
                        crate::brep_build::build_ring_prism(
                            (frame.u, frame.v, frame.d),
                            s_lo,
                            s_hi,
                            &[loop_pair],
                            feature_id,
                        )
                    })
                else {
                    return too_large();
                };
                current = match cut(&current, tool) {
                    Ok(shape) => shape,
                    Err(error) => return Some(Err(error)),
                };
            }
            continue;
        }
        let outer_wall = offset_loop(&rim, -2.0 * margin);
        let foot_ring = offset_loop(&rim, -margin);
        let past_ring = offset_loop(&rim, distance + margin);
        let (Some(outer_wall), Some(foot_ring), Some(past_ring)) = (outer_wall, foot_ring, past_ring) else {
            return too_large();
        };
        let (chamfer_lo, chamfer_hi) = if side > 0.0 {
            (foot_ring, past_ring)
        } else {
            (past_ring, foot_ring)
        };
        let outer_rim = signed_area(&rim) > 0.0;
        // The envelope's own outer loop runs counter-clockwise.
        let wall_loop = (
            ProfileLoop { segments: outer_wall.clone() },
            ProfileLoop { segments: outer_wall },
        );
        let chamfer_loop = (
            ProfileLoop { segments: reverse_loop(&chamfer_lo) },
            ProfileLoop { segments: reverse_loop(&chamfer_hi) },
        );
        let loops = if outer_rim {
            vec![wall_loop, chamfer_loop]
        } else {
            vec![chamfer_loop, wall_loop]
        };
        let tool = crate::brep_build::build_ring_prism(
            (frame.u, frame.v, frame.d),
            s_lo,
            s_hi,
            &loops,
            feature_id,
        )?;
        current = match cut(&current, tool) {
            Ok(shape) => shape,
            Err(error) => return Some(Err(error)),
        };
    }
    Some(Ok(current))
}

/// How a rim loop turns where one segment meets the next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Joint {
    Smooth,
    /// A sharp left turn: the material wedge is narrower than a half plane.
    Convex,
    Concave,
}

/// The joint at the end of each segment of a loop.
fn rim_joints(segments: &[ProfileSegment]) -> Vec<Joint> {
    let count = segments.len();
    (0..count)
        .map(|index| {
            let (ta, tb) = (
                tangent(&segments[index], true),
                tangent(&segments[(index + 1) % count], false),
            );
            let turn = cross2(ta, tb);
            if turn.abs() <= TANGENT_TOLERANCE && dot2(ta, tb) > 0.0 {
                Joint::Smooth
            } else if turn > 0.0 {
                Joint::Convex
            } else {
                Joint::Concave
            }
        })
        .collect()
}

/// The loop split at its sharp joints into runs of smoothly joined segments.
fn smooth_chains(segments: &[ProfileSegment], joints: &[Joint]) -> Vec<Vec<ProfileSegment>> {
    let count = segments.len();
    let Some(first_sharp) = joints.iter().position(|&joint| joint != Joint::Smooth) else {
        return vec![segments.to_vec()];
    };
    let mut chains = Vec::new();
    let mut chain = Vec::new();
    for step in 1..=count {
        let index = (first_sharp + step) % count;
        chain.push(segments[index].clone());
        if joints[index] != Joint::Smooth {
            chains.push(std::mem::take(&mut chain));
        }
    }
    chains
}

/// `segment` offset `delta` to the left of travel; `None` if an arc vanishes.
fn offset_segment(segment: &ProfileSegment, delta: f64) -> Option<ProfileSegment> {
    match segment {
        ProfileSegment::Line { start, end } => {
            let direction = normalize2([end[0] - start[0], end[1] - start[1]]);
            let left = [-direction[1] * delta, direction[0] * delta];
            Some(ProfileSegment::Line {
                start: [start[0] + left[0], start[1] + left[1]],
                end: [end[0] + left[0], end[1] + left[1]],
            })
        }
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            ..
        } => {
            let radius = radius - sweep.signum() * delta;
            (radius > 1.0e-6).then(|| arc(*center, radius, *start_angle, *sweep))
        }
    }
}

/// `segment` lengthened by `before` at its start and `after` at its end
/// along its own carrier (arcs by angle, short of a full turn).
fn extend_segment(segment: &ProfileSegment, before: f64, after: f64) -> Option<ProfileSegment> {
    match segment {
        ProfileSegment::Line { start, end } => {
            let t = normalize2([end[0] - start[0], end[1] - start[1]]);
            Some(ProfileSegment::Line {
                start: [start[0] - t[0] * before, start[1] - t[1] * before],
                end: [end[0] + t[0] * after, end[1] + t[1] * after],
            })
        }
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            ..
        } => {
            let turn = sweep.signum();
            let (a0, a1) = (before / radius, after / radius);
            let total = sweep.abs() + a0 + a1;
            (total < TAU - 1.0e-6).then(|| arc(*center, *radius, start_angle - turn * a0, turn * total))
        }
    }
}

/// Wedge removing a smooth run's chamfer: the region between the run offset
/// `wall` (outside the wall) and its chamfer surface (offset `delta_lo` at
/// the low section, `delta_hi` at the high one), closed by straight ends
/// normal to the run, which reaches `reach` past both ends. Returns the low
/// and high sections, counter-clockwise.
fn chain_wedge(
    chain: &[ProfileSegment],
    reach: f64,
    wall: f64,
    delta_lo: f64,
    delta_hi: f64,
) -> Option<(ProfileLoop, ProfileLoop)> {
    let mut run = chain.to_vec();
    let last = run.len() - 1;
    run[0] = extend_segment(&run[0], reach, 0.0)?;
    run[last] = extend_segment(&run[last], 0.0, reach)?;
    let offset = |delta: f64| -> Option<Vec<ProfileSegment>> {
        let mut out = run
            .iter()
            .map(|segment| offset_segment(segment, delta))
            .collect::<Option<Vec<_>>>()?;
        for index in 0..out.len().saturating_sub(1) {
            let point = match (&out[index], &out[index + 1]) {
                (ProfileSegment::Arc { end, .. }, _) => *end,
                (_, ProfileSegment::Arc { start, .. }) => *start,
                (_, ProfileSegment::Line { start, .. }) => *start,
            };
            if let ProfileSegment::Line { end, .. } = &mut out[index] {
                *end = point;
            }
            if let ProfileSegment::Line { start, .. } = &mut out[index + 1] {
                *start = point;
            }
        }
        Some(out)
    };
    let outside = offset(wall)?;
    let section = |delta: f64| -> Option<ProfileLoop> {
        let inside = offset(delta)?;
        let mut segments = outside.clone();
        segments.push(ProfileSegment::Line {
            start: outside.last()?.end(),
            end: inside.last()?.end(),
        });
        segments.extend(reverse_loop(&inside));
        segments.push(ProfileSegment::Line {
            start: inside.first()?.start(),
            end: outside.first()?.start(),
        });
        (signed_area(&segments) > 0.0).then_some(ProfileLoop { segments })
    };
    Some((section(delta_lo)?, section(delta_hi)?))
}

// ---------------------------------------------------------------------------
// Small vector helpers
// ---------------------------------------------------------------------------

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec3(v: cadpad_kernel::math::Vector3) -> [f64; 3] {
    [v.x, v.y, v.z]
}

fn pt(p: cadpad_kernel::math::Point3) -> [f64; 3] {
    [p.x, p.y, p.z]
}

fn dot2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn distance2(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn normalize2(a: [f64; 2]) -> [f64; 2] {
    let length = dot2(a, a).sqrt();
    if length > 0.0 { [a[0] / length, a[1] / length] } else { a }
}
