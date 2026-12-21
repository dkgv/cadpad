//! Analytic sweep and loft shapes built from circular profiles.
//!
//! Sweeps follow a straight polyline with a circular profile, publishing one
//! closed analytic cylinder per segment (exact cylinder for a single straight
//! segment). Lofts interpolate circular sections coaxially, publishing an
//! exact piecewise frustum (a single truncated cone for two sections).
use crate::WorkerError;
use crate::geometry::{
    Bounds, MassProperties, Mat3, add, cross, distance, dot, normalize, scale, sha256_hex, sub,
};
use crate::primitives::{
    Axis, CURVE_CIRCLE, CURVE_LINE, EdgeInfo, FaceInfo, SURFACE_CONE, SURFACE_CYLINDER,
    SURFACE_PLANE, SURFACE_TORUS, disk_bounds, parallel_axis_shift,
};
use crate::profile::{EdgeGeometry3D, Profile};
use serde_json::{Value, json};
use std::f64::consts::{PI, TAU};

fn orthonormal_basis(direction: [f64; 3]) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let d = normalize(direction);
    let helper = if d[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = normalize(cross(helper, d));
    let v = cross(d, u);
    (u, v, d)
}

fn circle_point(center: [f64; 3], radius: f64, u: [f64; 3], v: [f64; 3], theta: f64) -> [f64; 3] {
    let (sin, cos) = theta.sin_cos();
    add(
        center,
        add(scale(u, radius * cos), scale(v, radius * sin)),
    )
}

fn radial_dir(u: [f64; 3], v: [f64; 3], theta: f64) -> [f64; 3] {
    let (sin, cos) = theta.sin_cos();
    normalize(add(scale(u, cos), scale(v, sin)))
}

fn inertia_to_world(
    local: [[f64; 3]; 3],
    u: [f64; 3],
    v: [f64; 3],
    d: [f64; 3],
) -> [[f64; 3]; 3] {
    let q = [[u[0], v[0], d[0]], [u[1], v[1], d[1]], [u[2], v[2], d[2]]];
    let mut out = [[0.0; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            let mut value = 0.0;
            for i in 0..3 {
                for j in 0..3 {
                    value += q[row][i] * local[i][j] * q[col][j];
                }
            }
            out[row][col] = value;
        }
    }
    out
}

fn combine_mass(parts: &[MassProperties]) -> MassProperties {
    let volume: f64 = parts.iter().map(|part| part.volume).sum();
    let area: f64 = parts.iter().map(|part| part.area).sum();
    if volume <= 0.0 {
        return MassProperties {
            volume,
            area,
            centroid: [0.0; 3],
            inertia: [[0.0; 3]; 3],
        };
    }
    let mut centroid = [0.0; 3];
    for part in parts {
        centroid = add(centroid, scale(part.centroid, part.volume));
    }
    centroid = scale(centroid, 1.0 / volume);
    let mut inertia = [[0.0; 3]; 3];
    for part in parts {
        let shifted = parallel_axis_shift(
            part.inertia,
            part.volume,
            sub(part.centroid, centroid),
        );
        for row in 0..3 {
            for col in 0..3 {
                inertia[row][col] += shifted[row][col];
            }
        }
    }
    MassProperties {
        volume,
        area,
        centroid,
        inertia,
    }
}

#[derive(Clone, Debug)]
pub struct SweepCylinder {
    pub base: [f64; 3],
    pub direction: [f64; 3],
    pub radius: f64,
    pub height: f64,
}

impl SweepCylinder {
    pub fn top_center(&self) -> [f64; 3] {
        add(self.base, scale(self.direction, self.height))
    }

    pub fn basis(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        orthonormal_basis(self.direction)
    }

    pub fn volume(&self) -> f64 {
        PI * self.radius * self.radius * self.height
    }

    pub fn area(&self) -> f64 {
        2.0 * PI * self.radius * self.height + 2.0 * PI * self.radius * self.radius
    }

    pub fn mass_properties(&self) -> MassProperties {
        let (u, v, d) = self.basis();
        let volume = self.volume();
        let centroid = add(self.base, scale(d, self.height * 0.5));
        let transverse = volume * (self.radius * self.radius / 4.0 + self.height * self.height / 12.0);
        let axial = volume * self.radius * self.radius / 2.0;
        let local = [
            [transverse, 0.0, 0.0],
            [0.0, transverse, 0.0],
            [0.0, 0.0, axial],
        ];
        MassProperties {
            volume,
            area: self.area(),
            centroid,
            inertia: inertia_to_world(local, u, v, d),
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let q0 = rotation.mul_vec(self.base);
        let q1 = rotation.mul_vec(self.top_center());
        let dr = rotation.mul_vec(self.direction);
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for index in 0..3 {
            let radial = (1.0 - dr[index] * dr[index]).max(0.0).sqrt();
            let extent = self.radius * radial;
            min[index] = q0[index].min(q1[index]) - extent;
            max[index] = q0[index].max(q1[index]) + extent;
        }
        Bounds::from_min_max(min, max)
    }

    fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let (_, _, d) = self.basis();
        let end = if dot(direction, d) >= 0.0 {
            self.top_center()
        } else {
            self.base
        };
        let radial = sub(direction, scale(d, dot(direction, d)));
        let length = dot(radial, radial).sqrt();
        if length > 0.0 {
            add(end, scale(radial, self.radius / length))
        } else {
            end
        }
    }
}

#[derive(Clone, Debug)]
pub struct TorusArc {
    pub center: [f64; 3],
    pub axis: Axis,
    pub radius: f64,
    pub profile_radius: f64,
    pub start_angle: f64,
    pub sweep_angle: f64,
}

fn arc_max_dot(a: f64, b: f64, start: f64, sweep: f64) -> (f64, f64) {
    let full = (sweep.abs() - TAU).abs() <= 1.0e-7;
    if full {
        if a.abs() <= 1.0e-15 && b.abs() <= 1.0e-15 {
            return (0.0, start);
        }
        let amplitude = a.hypot(b);
        let theta = b.atan2(a);
        return (amplitude, theta);
    }
    let (lo, hi) = if sweep >= 0.0 {
        (start, start + sweep)
    } else {
        (start + sweep, start)
    };
    let eval = |theta: f64| a * theta.cos() + b * theta.sin();
    let mut best_theta = lo;
    let mut best = eval(lo);
    let high = eval(hi);
    if high > best {
        best = high;
        best_theta = hi;
    }
    if a.abs() > 1.0e-15 || b.abs() > 1.0e-15 {
        let base = b.atan2(a);
        let k_min = ((lo - base) / TAU).floor() as i64 - 1;
        let k_max = ((hi - base) / TAU).ceil() as i64 + 1;
        for k in k_min..=k_max {
            let theta = base + k as f64 * TAU;
            if theta >= lo - 1.0e-12 && theta <= hi + 1.0e-12 {
                let value = eval(theta);
                if value > best {
                    best = value;
                    best_theta = theta;
                }
            }
        }
    }
    (best, best_theta)
}

fn axis_from_direction(direction: [f64; 3]) -> Axis {
    if direction[2].abs() >= direction[0].abs() && direction[2].abs() >= direction[1].abs() {
        if direction[2] >= 0.0 { Axis::Z } else { Axis::NegZ }
    } else if direction[1].abs() >= direction[0].abs() {
        if direction[1] >= 0.0 { Axis::Y } else { Axis::NegY }
    } else if direction[0] >= 0.0 {
        Axis::X
    } else {
        Axis::NegX
    }
}

impl TorusArc {
    pub fn new(
        center: [f64; 3],
        axis: Axis,
        radius: f64,
        profile_radius: f64,
        start_angle: f64,
        sweep_angle: f64,
    ) -> Self {
        let sweep_angle = if (sweep_angle.abs() - TAU).abs() <= 1.0e-7 {
            sweep_angle.signum() * TAU
        } else {
            sweep_angle
        };
        Self {
            center,
            axis,
            radius,
            profile_radius,
            start_angle,
            sweep_angle,
        }
    }

    pub fn is_full(&self) -> bool {
        (self.sweep_angle.abs() - TAU).abs() <= 1.0e-7
    }

    fn basis(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        self.axis.basis()
    }

    pub fn radial(&self, theta: f64) -> [f64; 3] {
        let (u, v, _) = self.basis();
        let (sin, cos) = theta.sin_cos();
        add(scale(u, cos), scale(v, sin))
    }

    fn centerline(&self, theta: f64) -> [f64; 3] {
        add(self.center, scale(self.radial(theta), self.radius))
    }

    fn tangent(&self, theta: f64) -> [f64; 3] {
        let (u, v, _) = self.basis();
        let (sin, cos) = theta.sin_cos();
        let increasing = add(scale(u, -sin), scale(v, cos));
        let sign = if self.sweep_angle >= 0.0 { 1.0 } else { -1.0 };
        scale(increasing, sign)
    }

    fn start_point(&self) -> [f64; 3] {
        self.centerline(self.start_angle)
    }

    fn end_point(&self) -> [f64; 3] {
        self.centerline(self.start_angle + self.sweep_angle)
    }

    pub fn start_normal(&self) -> [f64; 3] {
        scale(self.tangent(self.start_angle), -1.0)
    }

    pub fn end_normal(&self) -> [f64; 3] {
        self.tangent(self.start_angle + self.sweep_angle)
    }

    pub fn arc_length(&self) -> f64 {
        self.radius * self.sweep_angle.abs()
    }

    pub fn volume(&self) -> f64 {
        PI * self.profile_radius * self.profile_radius * self.arc_length()
    }

    pub fn area(&self) -> f64 {
        let side = 2.0 * PI * self.profile_radius * self.arc_length();
        if self.is_full() {
            side
        } else {
            side + 2.0 * PI * self.profile_radius * self.profile_radius
        }
    }

    pub fn centroid(&self) -> [f64; 3] {
        if self.is_full() {
            return self.center;
        }
        let half = 0.5 * self.sweep_angle;
        let factor = if half.abs() <= 1.0e-8 {
            1.0 - half * half / 6.0
        } else {
            half.sin() / half
        };
        add(
            self.center,
            scale(self.radial(self.start_angle + half), self.radius * factor),
        )
    }

    fn mass_properties(&self) -> MassProperties {
        let volume = self.volume();
        let area = self.area();
        let centroid = self.centroid();
        let mut inertia = [[0.0; 3]; 3];
        let (_, _, normal) = self.basis();
        let slices = if self.is_full() {
            256
        } else {
            ((256.0 * self.sweep_angle.abs() / TAU).ceil() as usize).max(16)
        };
        let r = self.profile_radius;
        for slice in 0..slices {
            let theta =
                self.start_angle + self.sweep_angle * (slice as f64 + 0.5) / slices as f64;
            let ds = self.radius * self.sweep_angle.abs() / slices as f64;
            let mass = PI * r * r * ds;
            let radial = self.radial(theta);
            let tangent = self.tangent(theta);
            let local = [
                [mass * r * r / 4.0, 0.0, 0.0],
                [0.0, mass * r * r / 4.0, 0.0],
                [0.0, 0.0, mass * r * r / 2.0],
            ];
            let world = inertia_to_world(local, radial, normal, tangent);
            let offset = sub(self.centerline(theta), centroid);
            let shifted = parallel_axis_shift(world, mass, offset);
            for row in 0..3 {
                for col in 0..3 {
                    inertia[row][col] += shifted[row][col];
                }
            }
        }
        MassProperties {
            volume,
            area,
            centroid,
            inertia,
        }
    }

    fn support_scalar(&self, direction: [f64; 3]) -> f64 {
        let (u, v, normal) = self.basis();
        let a = dot(u, direction);
        let b = dot(v, direction);
        let dn = dot(normal, direction);
        let constant = dot(self.center, direction);
        if self.radius >= self.profile_radius - 1.0e-12 {
            let (g, _) = arc_max_dot(a, b, self.start_angle, self.sweep_angle);
            return constant
                + self.radius * g
                + self.profile_radius * (g * g + dn * dn).sqrt();
        }
        let samples = 512usize;
        let mut best = f64::NEG_INFINITY;
        for index in 0..=samples {
            let theta = self.start_angle + self.sweep_angle * index as f64 / samples as f64;
            let (sin, cos) = theta.sin_cos();
            let g = a * cos + b * sin;
            let value = constant
                + self.radius * g
                + self.profile_radius * (g * g + dn * dn).sqrt();
            if value > best {
                best = value;
            }
        }
        best
    }

    fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis_index in 0..3 {
            let mut unit = [0.0; 3];
            unit[axis_index] = 1.0;
            let local = rotation.transpose().mul_vec(unit);
            max[axis_index] = self.support_scalar(local);
            min[axis_index] = -self.support_scalar(scale(local, -1.0));
        }
        Bounds::from_min_max(min, max)
    }

    fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let (u, v, normal) = self.basis();
        let a = dot(u, direction);
        let b = dot(v, direction);
        let dn = dot(normal, direction);
        let mut best_theta = arc_max_dot(a, b, self.start_angle, self.sweep_angle).1;
        if self.radius < self.profile_radius - 1.0e-12 {
            let samples = 512usize;
            let mut best = f64::NEG_INFINITY;
            for index in 0..=samples {
                let theta = self.start_angle + self.sweep_angle * index as f64 / samples as f64;
                let (sin, cos) = theta.sin_cos();
                let g = a * cos + b * sin;
                let value = dot(self.center, direction)
                    + self.radius * g
                    + self.profile_radius * (g * g + dn * dn).sqrt();
                if value > best {
                    best = value;
                    best_theta = theta;
                }
            }
        }
        let radial = self.radial(best_theta);
        let projected = add(scale(radial, dot(direction, radial)), scale(normal, dn));
        let length = dot(projected, projected).sqrt();
        let base = self.centerline(best_theta);
        if length > 1.0e-15 {
            add(base, scale(projected, self.profile_radius / length))
        } else {
            base
        }
    }

    fn face_info(&self, index: usize) -> FaceInfo {
        let r = self.profile_radius;
        let circle = 2.0 * PI * r;
        let side_area = 2.0 * PI * r * self.arc_length();
        if self.is_full() {
            return FaceInfo {
                surface_type: "TORUS",
                type_code: SURFACE_TORUS,
                area: side_area,
                perimeter: 0.0,
                curved_perimeter: 0.0,
                center: self.centroid(),
                normal: None,
                radius: Some(r),
                bottom_radius: None,
                top_radius: None,
            };
        }
        match index {
            0 => FaceInfo {
                surface_type: "TORUS",
                type_code: SURFACE_TORUS,
                area: side_area,
                perimeter: 2.0 * circle,
                curved_perimeter: 2.0 * circle,
                center: self.centroid(),
                normal: None,
                radius: Some(r),
                bottom_radius: None,
                top_radius: None,
            },
            1 => FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * r * r,
                perimeter: circle,
                curved_perimeter: circle,
                center: self.end_point(),
                normal: Some(self.end_normal()),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            },
            _ => FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * r * r,
                perimeter: circle,
                curved_perimeter: circle,
                center: self.start_point(),
                normal: Some(self.start_normal()),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            },
        }
    }

    fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if self.is_full() {
            return self.rotated_bounds(rotation);
        }
        let r = self.profile_radius;
        match index {
            0 => self.rotated_bounds(rotation),
            1 => disk_bounds(self.end_point(), self.end_normal(), r, rotation),
            _ => disk_bounds(self.start_point(), self.start_normal(), r, rotation),
        }
    }

    fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        if self.is_full() {
            return Vec::new();
        }
        let (_, _, normal) = self.basis();
        let start = self.start_angle;
        let end = self.start_angle + self.sweep_angle;
        let start_radial = self.radial(start);
        let end_radial = self.radial(end);
        vec![
            EdgeGeometry3D::Arc {
                center: self.centerline(start),
                e1: start_radial,
                e2: normal,
                radius: self.profile_radius,
                start_angle: 0.0,
                sweep: TAU,
            },
            EdgeGeometry3D::Arc {
                center: self.centerline(end),
                e1: end_radial,
                e2: normal,
                radius: self.profile_radius,
                start_angle: 0.0,
                sweep: TAU,
            },
        ]
    }

    fn edge_info(&self, index: usize) -> EdgeInfo {
        let geometry = self.edge_geometries()[index].clone();
        EdgeInfo {
            curve_type: geometry.curve_type(),
            type_code: CURVE_CIRCLE,
            length: geometry.length(),
            center: geometry.center(),
            radius: geometry.radius(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum SweepPiece {
    Cylinder(SweepCylinder),
    Arc(TorusArc),
}

impl SweepPiece {
    fn face_count(&self) -> usize {
        match self {
            Self::Cylinder(_) => 3,
            Self::Arc(arc) => {
                if arc.is_full() {
                    1
                } else {
                    3
                }
            }
        }
    }

    fn edge_count(&self) -> usize {
        match self {
            Self::Cylinder(_) => 2,
            Self::Arc(arc) => {
                if arc.is_full() {
                    0
                } else {
                    2
                }
            }
        }
    }

    fn has_caps(&self) -> bool {
        !matches!(self, Self::Arc(arc) if arc.is_full())
    }

    fn volume(&self) -> f64 {
        match self {
            Self::Cylinder(segment) => segment.volume(),
            Self::Arc(arc) => arc.volume(),
        }
    }

    fn area(&self) -> f64 {
        match self {
            Self::Cylinder(segment) => segment.area(),
            Self::Arc(arc) => arc.area(),
        }
    }

    fn mass_properties(&self) -> MassProperties {
        match self {
            Self::Cylinder(segment) => segment.mass_properties(),
            Self::Arc(arc) => arc.mass_properties(),
        }
    }

    fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        match self {
            Self::Cylinder(segment) => segment.rotated_bounds(rotation),
            Self::Arc(arc) => arc.rotated_bounds(rotation),
        }
    }

    fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        match self {
            Self::Cylinder(segment) => segment.support_local(direction),
            Self::Arc(arc) => arc.support_local(direction),
        }
    }

    fn face_info(&self, local: usize) -> FaceInfo {
        match self {
            Self::Cylinder(segment) => {
                let (_, _, d) = segment.basis();
                let r = segment.radius;
                let circle = 2.0 * PI * r;
                match local {
                    0 => FaceInfo {
                        surface_type: "CYLINDER",
                        type_code: SURFACE_CYLINDER,
                        area: 2.0 * PI * r * segment.height,
                        perimeter: 2.0 * circle,
                        curved_perimeter: 2.0 * circle,
                        center: add(segment.base, scale(d, segment.height * 0.5)),
                        normal: None,
                        radius: Some(r),
                        bottom_radius: None,
                        top_radius: None,
                    },
                    1 => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: PI * r * r,
                        perimeter: circle,
                        curved_perimeter: circle,
                        center: segment.top_center(),
                        normal: Some(d),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                    _ => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: PI * r * r,
                        perimeter: circle,
                        curved_perimeter: circle,
                        center: segment.base,
                        normal: Some(scale(d, -1.0)),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                }
            }
            Self::Arc(arc) => arc.face_info(local),
        }
    }

    fn face_rotated_bounds(&self, local: usize, rotation: Mat3) -> Bounds {
        match self {
            Self::Cylinder(segment) => {
                let (_, _, d) = segment.basis();
                match local {
                    0 => segment.rotated_bounds(rotation),
                    1 => disk_bounds(segment.top_center(), d, segment.radius, rotation),
                    _ => disk_bounds(segment.base, scale(d, -1.0), segment.radius, rotation),
                }
            }
            Self::Arc(arc) => arc.face_rotated_bounds(local, rotation),
        }
    }

    fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        match self {
            Self::Cylinder(segment) => {
                let (u, v, _) = segment.basis();
                let mut edges = Vec::new();
                for center in [segment.base, segment.top_center()] {
                    edges.push(EdgeGeometry3D::Arc {
                        center,
                        e1: u,
                        e2: v,
                        radius: segment.radius,
                        start_angle: 0.0,
                        sweep: TAU,
                    });
                }
                edges
            }
            Self::Arc(arc) => arc.edge_geometries(),
        }
    }

    fn edge_info(&self, local: usize) -> EdgeInfo {
        match self {
            Self::Cylinder(segment) => {
                let (u, v, _) = segment.basis();
                let center = if local == 0 {
                    segment.base
                } else {
                    segment.top_center()
                };
                let geometry = EdgeGeometry3D::Arc {
                    center,
                    e1: u,
                    e2: v,
                    radius: segment.radius,
                    start_angle: 0.0,
                    sweep: TAU,
                };
                EdgeInfo {
                    curve_type: geometry.curve_type(),
                    type_code: CURVE_CIRCLE,
                    length: geometry.length(),
                    center: geometry.center(),
                    radius: geometry.radius(),
                }
            }
            Self::Arc(arc) => arc.edge_info(local),
        }
    }

    fn fingerprint_json(&self) -> Value {
        match self {
            Self::Cylinder(segment) => json!({
                "kind": "cylinder",
                "base": segment.base,
                "direction": segment.direction,
                "radius": segment.radius,
                "height": segment.height,
            }),
            Self::Arc(arc) => json!({
                "kind": "torus_arc",
                "center": arc.center,
                "axis": arc.axis.as_str(),
                "radius": arc.radius,
                "profile_radius": arc.profile_radius,
                "start_angle": arc.start_angle,
                "sweep_angle": arc.sweep_angle,
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SweepShape {
    pub pieces: Vec<SweepPiece>,
    pub feature_id: String,
}

impl SweepShape {
    pub fn new(segments: Vec<SweepCylinder>, feature_id: &str) -> Self {
        Self {
            pieces: segments.into_iter().map(SweepPiece::Cylinder).collect(),
            feature_id: feature_id.to_owned(),
        }
    }

    pub fn from_pieces(pieces: Vec<SweepPiece>, feature_id: &str) -> Self {
        Self {
            pieces,
            feature_id: feature_id.to_owned(),
        }
    }

    fn piece_at_face(&self, index: usize) -> (&SweepPiece, usize) {
        let mut offset = 0usize;
        for piece in &self.pieces {
            let count = piece.face_count();
            if index < offset + count {
                return (piece, index - offset);
            }
            offset += count;
        }
        let last = self.pieces.len().saturating_sub(1);
        (&self.pieces[last], index.saturating_sub(offset))
    }

    fn piece_at_edge(&self, index: usize) -> (&SweepPiece, usize) {
        let mut offset = 0usize;
        for piece in &self.pieces {
            let count = piece.edge_count();
            if index < offset + count {
                return (piece, index - offset);
            }
            offset += count;
        }
        let last = self.pieces.len().saturating_sub(1);
        (&self.pieces[last], index.saturating_sub(offset))
    }

    pub fn volume(&self) -> f64 {
        self.pieces.iter().map(SweepPiece::volume).sum()
    }

    pub fn area(&self) -> f64 {
        self.pieces.iter().map(SweepPiece::area).sum()
    }

    pub fn mass_properties(&self) -> MassProperties {
        let parts: Vec<MassProperties> = self
            .pieces
            .iter()
            .map(SweepPiece::mass_properties)
            .collect();
        combine_mass(&parts)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for piece in &self.pieces {
            let bounds = piece.rotated_bounds(rotation);
            for index in 0..3 {
                min[index] = min[index].min(bounds.min[index]);
                max[index] = max[index].max(bounds.max[index]);
            }
        }
        Bounds::from_min_max(min, max)
    }

    pub fn fingerprint(&self) -> String {
        let all_cylinders = self
            .pieces
            .iter()
            .all(|piece| matches!(piece, SweepPiece::Cylinder(_)));
        if all_cylinders {
            let segments: Vec<_> = self
                .pieces
                .iter()
                .map(|piece| match piece {
                    SweepPiece::Cylinder(segment) => json!({
                        "base": segment.base,
                        "direction": segment.direction,
                        "radius": segment.radius,
                        "height": segment.height,
                    }),
                    SweepPiece::Arc(_) => Value::Null,
                })
                .collect();
            let canonical = json!({"kind": "sweep", "segments": segments});
            return sha256_hex(canonical.to_string().as_bytes());
        }
        let pieces: Vec<_> = self
            .pieces
            .iter()
            .map(SweepPiece::fingerprint_json)
            .collect();
        let canonical = json!({"kind": "sweep", "pieces": pieces});
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        self.pieces.iter().map(SweepPiece::face_count).sum()
    }

    pub fn edge_count(&self) -> usize {
        self.pieces.iter().map(SweepPiece::edge_count).sum()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let (piece, local) = self.piece_at_face(index);
        piece.face_info(local)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let (piece, local) = self.piece_at_face(index);
        piece.face_rotated_bounds(local, rotation)
    }

    pub fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        let mut edges = Vec::new();
        for piece in &self.pieces {
            edges.extend(piece.edge_geometries());
        }
        edges
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let (piece, local) = self.piece_at_edge(index);
        piece.edge_info(local)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let geometry = self.edge_geometries()[index].clone();
        geometry.rotated_bounds(rotation)
    }

    pub fn edge_circle_axis(&self, index: usize) -> Option<Axis> {
        let (piece, _local) = self.piece_at_edge(index);
        match piece {
            SweepPiece::Cylinder(segment) => Some(axis_from_direction(segment.direction)),
            SweepPiece::Arc(_) => None,
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let mut best = self.pieces[0].support_local(direction);
        let mut best_value = f64::NEG_INFINITY;
        for piece in &self.pieces {
            let point = piece.support_local(direction);
            let value = dot(point, direction);
            if value > best_value {
                best_value = value;
                best = point;
            }
        }
        best
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = Vec::new();
        let single_cylinder = self.pieces.len() == 1
            && matches!(self.pieces[0], SweepPiece::Cylinder(_));
        let mut offset = 0usize;
        for piece in &self.pieces {
            let start = offset;
            match piece {
                SweepPiece::Cylinder(_) => {
                    roles.push((format!("{}/side", self.feature_id), start));
                    if single_cylinder {
                        roles.push((format!("{}/top", self.feature_id), start + 1));
                        roles.push((format!("{}/bottom", self.feature_id), start + 2));
                        roles.push(("top".to_owned(), start + 1));
                        roles.push(("bottom".to_owned(), start + 2));
                    }
                }
                SweepPiece::Arc(_) => {
                    roles.push((format!("{}/side", self.feature_id), start));
                }
            }
            offset += piece.face_count();
        }
        if self.pieces.first().is_some_and(SweepPiece::has_caps) {
            roles.push((format!("{}/start", self.feature_id), 2));
        }
        if self.pieces.last().is_some_and(SweepPiece::has_caps) {
            let mut last_offset = 0usize;
            for piece in &self.pieces[..self.pieces.len() - 1] {
                last_offset += piece.face_count();
            }
            roles.push((format!("{}/end", self.feature_id), last_offset + 1));
        }
        roles
    }
}

fn clip_polygon_half_plane(polygon: &[[f64; 2]], a: f64, b: f64, c: f64) -> Vec<[f64; 2]> {
    if polygon.is_empty() {
        return Vec::new();
    }
    let value = |point: [f64; 2]| a * point[0] + b * point[1] + c;
    let eps = 1.0e-12;
    let mut out = Vec::new();
    let mut previous = *polygon.last().unwrap();
    let mut previous_value = value(previous);
    let mut previous_inside = previous_value >= -eps;
    for &current in polygon {
        let current_value = value(current);
        let current_inside = current_value >= -eps;
        if current_inside != previous_inside {
            let denominator = previous_value - current_value;
            let t = if denominator.abs() > 1.0e-15 {
                (previous_value / denominator).clamp(0.0, 1.0)
            } else {
                0.0
            };
            out.push([
                previous[0] + (current[0] - previous[0]) * t,
                previous[1] + (current[1] - previous[1]) * t,
            ]);
        }
        if current_inside {
            out.push(current);
        }
        previous = current;
        previous_value = current_value;
        previous_inside = current_inside;
    }
    let mut cleaned: Vec<[f64; 2]> = Vec::with_capacity(out.len());
    for point in out {
        let duplicate = cleaned.last().is_some_and(|last| {
            (last[0] - point[0]).abs() <= 1.0e-12 && (last[1] - point[1]).abs() <= 1.0e-12
        });
        if !duplicate {
            cleaned.push(point);
        }
    }
    if cleaned.len() > 1 {
        let first = cleaned[0];
        let last = *cleaned.last().unwrap();
        if (first[0] - last[0]).abs() <= 1.0e-12 && (first[1] - last[1]).abs() <= 1.0e-12 {
            cleaned.pop();
        }
    }
    cleaned
}

fn polygon_area(polygon: &[[f64; 2]]) -> f64 {
    if polygon.len() < 3 {
        return 0.0;
    }
    let mut area = 0.0;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        area += a[0] * b[1] - b[0] * a[1];
    }
    area.abs() * 0.5
}

/// Area centroid of a simple polygon; falls back to the vertex mean when the
/// polygon has no area.
fn polygon_centroid(polygon: &[[f64; 2]]) -> [f64; 2] {
    let mut twice_area = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        cx += (a[0] + b[0]) * cross;
        cy += (a[1] + b[1]) * cross;
    }
    if twice_area.abs() <= 1.0e-15 {
        let count = polygon.len().max(1) as f64;
        return [
            polygon.iter().map(|point| point[0]).sum::<f64>() / count,
            polygon.iter().map(|point| point[1]).sum::<f64>() / count,
        ];
    }
    [cx / (3.0 * twice_area), cy / (3.0 * twice_area)]
}

#[derive(Clone, Debug)]
pub struct HelixFaceMesh {
    pub face_type: u32,
    pub vertices: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

fn mesh_face_area(face: &HelixFaceMesh) -> f64 {
    let mut area = 0.0;
    for triangle in &face.triangles {
        let a = face.vertices[triangle[0] as usize];
        let b = face.vertices[triangle[1] as usize];
        let c = face.vertices[triangle[2] as usize];
        let cross = cross(sub(b, a), sub(c, a));
        area += 0.5 * dot(cross, cross).sqrt();
    }
    area
}

fn mesh_mass_properties(faces: &[HelixFaceMesh]) -> MassProperties {
    let mut volume6 = 0.0;
    let mut first = [0.0; 3];
    let mut second = [[0.0; 3]; 3];
    let mut area = 0.0;
    for face in faces {
        for triangle in &face.triangles {
            let a = face.vertices[triangle[0] as usize];
            let b = face.vertices[triangle[1] as usize];
            let c = face.vertices[triangle[2] as usize];
            let normal = cross(sub(b, a), sub(c, a));
            area += 0.5 * dot(normal, normal).sqrt();
            let v6 = dot(a, cross(b, c));
            volume6 += v6;
            let sum = add(add(a, b), c);
            for row in 0..3 {
                first[row] += v6 * sum[row] / 24.0;
            }
            for row in 0..3 {
                for column in 0..3 {
                    second[row][column] +=
                        v6 / 120.0
                            * (a[row] * a[column]
                                + b[row] * b[column]
                                + c[row] * c[column]
                                + sum[row] * sum[column]);
                }
            }
        }
    }
    let volume = volume6 / 6.0;
    if volume.abs() <= 1.0e-15 {
        return MassProperties {
            volume,
            area,
            centroid: [0.0; 3],
            inertia: [[0.0; 3]; 3],
        };
    }
    let centroid = [
        first[0] / volume,
        first[1] / volume,
        first[2] / volume,
    ];
    let mut inertia = [[0.0; 3]; 3];
    for row in 0..3 {
        for column in 0..3 {
            let origin = if row == column {
                second[(row + 1) % 3][(row + 1) % 3] + second[(row + 2) % 3][(row + 2) % 3]
            } else {
                -second[row][column]
            };
            let parallel = if row == column {
                volume * (dot(centroid, centroid) - centroid[row] * centroid[row])
            } else {
                -volume * centroid[row] * centroid[column]
            };
            inertia[row][column] = origin - parallel;
        }
    }
    MassProperties {
        volume,
        area,
        centroid,
        inertia,
    }
}

/// Profile sweep along a helix with the radial frame. The profile x
/// coordinate is radial from the helix axis and y is axial. A rectangular
/// profile is trimmed to the path axial span so it cannot overhang either end;
/// a circular profile stays centred on the path with planar end caps normal to
/// the profile plane.
#[derive(Clone, Debug)]
pub struct HelixSweepShape {
    pub center: [f64; 3],
    pub u: [f64; 3],
    pub v: [f64; 3],
    pub normal: [f64; 3],
    pub radius: f64,
    pub lead: f64,
    pub height: f64,
    pub handed: f64,
    pub start_angle: f64,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub feature_id: String,
    circle_radius: Option<f64>,
    polygon: Option<Vec<[f64; 2]>>,
    polygon_infos: Vec<FaceInfo>,
    lower_span: (f64, f64),
    upper_span: (f64, f64),
    side_area: f64,
    lower_area: f64,
    upper_area: f64,
    mass: MassProperties,
}

impl HelixSweepShape {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        center: [f64; 3],
        axis: Axis,
        radius: f64,
        lead: f64,
        height: f64,
        handed: f64,
        start_angle: f64,
        x_min: f64,
        x_max: f64,
        y_min: f64,
        y_max: f64,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        Self::construct(
            center,
            axis,
            radius,
            lead,
            height,
            handed,
            start_angle,
            x_min,
            x_max,
            y_min,
            y_max,
            None,
            None,
            feature_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_circle(
        center: [f64; 3],
        axis: Axis,
        radius: f64,
        lead: f64,
        height: f64,
        handed: f64,
        start_angle: f64,
        profile_radius: f64,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        Self::construct(
            center,
            axis,
            radius,
            lead,
            height,
            handed,
            start_angle,
            -profile_radius,
            profile_radius,
            -profile_radius,
            profile_radius,
            Some(profile_radius),
            None,
            feature_id,
        )
    }

    /// Construct an untrimmed radial sweep of a convex straight-edged polygon.
    #[allow(clippy::too_many_arguments)]
    pub fn new_polygon(
        center: [f64; 3],
        axis: Axis,
        radius: f64,
        lead: f64,
        height: f64,
        handed: f64,
        start_angle: f64,
        polygon: Vec<[f64; 2]>,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let invalid = |message: String| {
            WorkerError::invalid_parameter("profile", message).feature(feature_id)
        };
        if polygon.len() < 3 || polygon.len() > 256 {
            return Err(invalid(format!(
                "Feature `{feature_id}` helix polygon profile needs 3 to 256 vertices"
            )));
        }
        let mut signed_twice_area = 0.0;
        for index in 0..polygon.len() {
            let a = polygon[index];
            let b = polygon[(index + 1) % polygon.len()];
            if a.iter().chain(b.iter()).any(|value| !value.is_finite()) {
                return Err(invalid(format!(
                    "Feature `{feature_id}` helix polygon coordinates must be finite"
                )));
            }
            signed_twice_area += a[0] * b[1] - b[0] * a[1];
        }
        if signed_twice_area.abs() <= 1.0e-12 {
            return Err(invalid(format!(
                "Feature `{feature_id}` helix sweep profile has no area"
            )));
        }
        // Normalise to counter-clockwise in the (radial, axial) plane so the
        // side faces, caps and their winding are independent of input order.
        let mut polygon = polygon;
        if signed_twice_area < 0.0 {
            polygon.reverse();
        }
        let orientation = 1.0;
        for index in 0..polygon.len() {
            let a = polygon[index];
            let b = polygon[(index + 1) % polygon.len()];
            let c = polygon[(index + 2) % polygon.len()];
            let ab = [b[0] - a[0], b[1] - a[1]];
            let bc = [c[0] - b[0], c[1] - b[1]];
            if ab[0].hypot(ab[1]) <= 1.0e-9 {
                return Err(invalid(format!(
                    "Feature `{feature_id}` helix polygon has a zero-length edge"
                )));
            }
            let turn = ab[0] * bc[1] - ab[1] * bc[0];
            if turn * orientation < -1.0e-10 {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` helix sweep requires a circular profile or a convex straight-edged polygon without holes by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
        }
        let (x_min, x_max) = polygon.iter().fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(min, max), point| (min.min(point[0]), max.max(point[0])),
        );
        let (y_min, y_max) = polygon.iter().fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(min, max), point| (min.min(point[1]), max.max(point[1])),
        );
        Self::construct(
            center,
            axis,
            radius,
            lead,
            height,
            handed,
            start_angle,
            x_min,
            x_max,
            y_min,
            y_max,
            None,
            Some(polygon),
            feature_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn construct(
        center: [f64; 3],
        axis: Axis,
        radius: f64,
        lead: f64,
        height: f64,
        handed: f64,
        start_angle: f64,
        x_min: f64,
        x_max: f64,
        y_min: f64,
        y_max: f64,
        circle_radius: Option<f64>,
        polygon: Option<Vec<[f64; 2]>>,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let invalid = |param: &str, message: String| {
            WorkerError::invalid_parameter(param, message).feature(feature_id)
        };
        if !(radius > 0.0) || !radius.is_finite() {
            return Err(invalid(
                "path",
                format!("Feature `{feature_id}` helix radius must be positive"),
            ));
        }
        if !(lead > 0.0) || !lead.is_finite() {
            return Err(invalid(
                "path",
                format!("Feature `{feature_id}` helix lead must be positive"),
            ));
        }
        if !(height > 0.0) || !height.is_finite() {
            return Err(invalid(
                "path",
                format!("Feature `{feature_id}` helix height must be positive"),
            ));
        }
        if !(x_max > x_min) || !(y_max > y_min) || !x_min.is_finite() || !x_max.is_finite()
            || !y_min.is_finite()
            || !y_max.is_finite()
        {
            return Err(invalid(
                "profile",
                format!("Feature `{feature_id}` helix sweep profile is degenerate"),
            ));
        }
        if radius + x_min <= 1.0e-9 {
            return Err(invalid(
                "profile",
                format!(
                    "Feature `{feature_id}` radial sweep self-intersects: profile min x {x_min:.6} mm reaches the path axis for path radius {radius:.6} mm"
                ),
            ));
        }
        let (lower_span, upper_span) = if circle_radius.is_some() || polygon.is_some() {
            ((0.0, 0.0), (0.0, 0.0))
        } else {
            if !(y_min < -1.0e-9 && y_max > 1.0e-9) {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` candidate helix sweep requires an axial profile straddling the profile origin"
                    ),
                )
                .feature(feature_id));
            }
            let lower_lo = y_min.max(-height);
            let lower_hi = y_max.min(0.0);
            let upper_lo = y_min.max(0.0);
            let upper_hi = y_max.min(height);
            if lower_hi <= lower_lo + 1.0e-9 || upper_hi <= upper_lo + 1.0e-9 {
                return Err(invalid(
                    "path",
                    format!("Feature `{feature_id}` helix scope has no trimmed end caps"),
                ));
            }
            ((lower_lo, lower_hi), (upper_lo, upper_hi))
        };
        let (u, v, normal) = axis.basis();
        let mut shape = Self {
            center,
            u,
            v,
            normal,
            radius,
            lead,
            height,
            handed: if handed >= 0.0 { 1.0 } else { -1.0 },
            start_angle,
            x_min,
            x_max,
            y_min,
            y_max,
            feature_id: feature_id.to_owned(),
            circle_radius,
            polygon,
            polygon_infos: Vec::new(),
            lower_span,
            upper_span,
            side_area: 0.0,
            lower_area: 0.0,
            upper_area: 0.0,
            mass: MassProperties {
                volume: 0.0,
                area: 0.0,
                centroid: [0.0; 3],
                inertia: [[0.0; 3]; 3],
            },
        };
        if let Some(profile_radius) = circle_radius {
            shape.lower_area = PI * profile_radius * profile_radius;
            shape.upper_area = PI * profile_radius * profile_radius;
        } else if let Some(polygon) = &shape.polygon {
            shape.lower_area = polygon_area(polygon);
            shape.upper_area = shape.lower_area;
        } else {
            shape.lower_area = shape.cap_area(shape.lower_span.1 - shape.lower_span.0);
            shape.upper_area = shape.cap_area(shape.upper_span.1 - shape.upper_span.0);
        }
        let faces = shape.mesh_faces(crate::DEFAULT_DEFLECTION);
        let mesh = mesh_mass_properties(&faces);
        shape.side_area = faces[..faces.len().saturating_sub(2)]
            .iter()
            .map(mesh_face_area)
            .sum();
        if let Some(polygon) = shape.polygon.clone() {
            let edge_count = polygon.len();
            let cap_perimeter: f64 = (0..edge_count)
                .map(|index| {
                    let a = polygon[index];
                    let b = polygon[(index + 1) % edge_count];
                    (b[0] - a[0]).hypot(b[1] - a[1])
                })
                .sum();
            let helix_length = |x: f64| -> f64 {
                shape.height * (1.0 + (TAU * (shape.radius + x) / shape.lead).powi(2)).sqrt()
            };
            let mut infos = Vec::with_capacity(faces.len());
            for (index, face) in faces.iter().enumerate() {
                if index < edge_count {
                    let a = polygon[index];
                    let b = polygon[(index + 1) % edge_count];
                    let edge_length = (b[0] - a[0]).hypot(b[1] - a[1]);
                    let helices = helix_length(a[0]) + helix_length(b[0]);
                    let sum = face
                        .vertices
                        .iter()
                        .fold([0.0; 3], |acc, point| add(acc, *point));
                    let center = if face.vertices.is_empty() {
                        shape.center
                    } else {
                        scale(sum, 1.0 / face.vertices.len() as f64)
                    };
                    infos.push(FaceInfo {
                        surface_type: "TORUS",
                        type_code: SURFACE_TORUS,
                        area: mesh_face_area(face),
                        perimeter: helices + 2.0 * edge_length,
                        curved_perimeter: helices,
                        center,
                        normal: None,
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    });
                } else {
                    let upper = index == edge_count + 1;
                    let (center, normal) = shape.polygon_cap_geometry(&polygon, upper);
                    infos.push(FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: shape.lower_area,
                        perimeter: cap_perimeter,
                        curved_perimeter: 0.0,
                        center,
                        normal: Some(normal),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    });
                }
            }
            shape.polygon_infos = infos;
        }
        shape.mass = MassProperties {
            volume: shape.exact_volume(),
            area: shape.side_area + shape.lower_area + shape.upper_area,
            centroid: mesh.centroid,
            inertia: mesh.inertia,
        };
        Ok(shape)
    }

    /// Counter-clockwise polygon profile (radial x, axial y) when the sweep was
    /// built from one.
    pub fn polygon_profile(&self) -> Option<&[[f64; 2]]> {
        self.polygon.as_deref()
    }

    fn angle_at(&self, t: f64) -> f64 {
        self.start_angle + self.handed * TAU * t / self.lead
    }

    fn radial_at(&self, angle: f64) -> [f64; 3] {
        let (sin, cos) = angle.sin_cos();
        add(scale(self.u, cos), scale(self.v, sin))
    }

    fn point(&self, t: f64, x: f64, y: f64) -> [f64; 3] {
        let radial = self.radial_at(self.angle_at(t));
        add(
            self.center,
            add(
                scale(radial, self.radius + x),
                scale(self.normal, t + y),
            ),
        )
    }

    fn q_polygon(&self) -> Vec<[f64; 2]> {
        let rectangle = [
            [0.0, self.y_min],
            [self.height, self.y_min],
            [self.height, self.y_max],
            [0.0, self.y_max],
        ];
        let polygon = clip_polygon_half_plane(&rectangle, 1.0, 1.0, 0.0);
        clip_polygon_half_plane(&polygon, -1.0, -1.0, self.height)
    }

    pub fn exact_volume(&self) -> f64 {
        if let Some(profile_radius) = self.circle_radius {
            return (TAU / self.lead)
                * self.height
                * self.radius
                * PI
                * profile_radius
                * profile_radius;
        }
        if let Some(polygon) = &self.polygon {
            let mut twice_area = 0.0;
            let mut six_moment_x = 0.0;
            for index in 0..polygon.len() {
                let a = polygon[index];
                let b = polygon[(index + 1) % polygon.len()];
                let cross = a[0] * b[1] - b[0] * a[1];
                twice_area += cross;
                six_moment_x += cross * (a[0] + b[0]);
            }
            // ∫ x dA = Σ cross(a,b) (a.x+b.x) / 6. The signed
            // orientation cancels when the Jacobian's absolute value is taken.
            let radial_integral = self.radius * twice_area / 2.0 + six_moment_x / 6.0;
            return ((TAU / self.lead) * self.height * radial_integral).abs();
        }
        let area = polygon_area(&self.q_polygon());
        let width = self.x_max - self.x_min;
        let radial_integral =
            self.radius * width + 0.5 * (self.x_max * self.x_max - self.x_min * self.x_min);
        (TAU / self.lead) * area * radial_integral
    }

    fn cap_area(&self, axial_width: f64) -> f64 {
        let span = (TAU / self.lead) * axial_width;
        let inner = self.radius + self.x_min;
        let outer = self.radius + self.x_max;
        0.5 * span * (outer * outer - inner * inner)
    }

    fn circle_cap_geometry(&self, upper: bool) -> ([f64; 3], [f64; 3]) {
        let t = if upper { self.height } else { 0.0 };
        let angle = self.angle_at(t);
        let radial = self.radial_at(angle);
        let center = add(
            self.center,
            add(scale(radial, self.radius), scale(self.normal, t)),
        );
        let (sin, cos) = angle.sin_cos();
        let tangent = add(scale(self.u, -sin), scale(self.v, cos));
        let sign = if upper { self.handed } else { -self.handed };
        (center, scale(tangent, sign))
    }

    /// Centre and outward normal of a polygon cap. The cap lies in the
    /// radial/axial plane at the helix angle, so its normal is the helix
    /// tangent, pointing against the sweep at the start and along it at the end.
    fn polygon_cap_geometry(&self, polygon: &[[f64; 2]], upper: bool) -> ([f64; 3], [f64; 3]) {
        let t = if upper { self.height } else { 0.0 };
        let [cx, cy] = polygon_centroid(polygon);
        let center = self.point(t, cx, cy);
        let (sin, cos) = self.angle_at(t).sin_cos();
        let tangent = add(scale(self.u, -sin), scale(self.v, cos));
        let sign = if upper { self.handed } else { -self.handed };
        (center, scale(tangent, sign))
    }

    fn polygon_cap_points(&self, polygon: &[[f64; 2]], upper: bool) -> Vec<[f64; 3]> {
        let t = if upper { self.height } else { 0.0 };
        polygon
            .iter()
            .map(|point| self.point(t, point[0], point[1]))
            .collect()
    }

    fn mesh_faces_polygon(&self, polygon: &[[f64; 2]], deflection: f64) -> Vec<HelixFaceMesh> {
        let outer_radius = self.radius + self.x_max;
        let per_turn = crate::mesh::circle_segments(outer_radius, deflection).max(1);
        let total_angle = TAU * self.height / self.lead;
        let slice_count = ((total_angle / (TAU / per_turn as f64)).ceil() as usize)
            .max(1)
            .min(4096);
        let count = polygon.len();
        // Triangles are authored for a left-handed helix and flipped for a
        // right-handed one so sides and caps share one outward winding.
        let flip = self.handed > 0.0;
        let oriented = |triangle: [u32; 3]| -> [u32; 3] {
            if flip {
                [triangle[0], triangle[2], triangle[1]]
            } else {
                triangle
            }
        };
        let mut faces = Vec::with_capacity(count + 2);
        for edge in 0..count {
            let start = polygon[edge];
            let end = polygon[(edge + 1) % count];
            let mut vertices = Vec::with_capacity((slice_count + 1) * 2);
            for slice in 0..=slice_count {
                let t = self.height * slice as f64 / slice_count as f64;
                vertices.push(self.point(t, start[0], start[1]));
                vertices.push(self.point(t, end[0], end[1]));
            }
            let mut triangles = Vec::with_capacity(slice_count * 2);
            for slice in 0..slice_count {
                let a = (slice * 2) as u32;
                let b = a + 1;
                let d = a + 2;
                let c = a + 3;
                triangles.push(oriented([a, b, d]));
                triangles.push(oriented([b, c, d]));
            }
            faces.push(HelixFaceMesh {
                face_type: SURFACE_TORUS,
                vertices,
                normals: Vec::new(),
                triangles,
            });
        }
        let [cx, cy] = polygon_centroid(polygon);
        for upper in [false, true] {
            let t = if upper { self.height } else { 0.0 };
            let mut vertices = Vec::with_capacity(count + 1);
            vertices.push(self.point(t, cx, cy));
            vertices.extend(self.polygon_cap_points(polygon, upper));
            let triangles = (0..count)
                .map(|index| {
                    let next = (index + 1) % count;
                    let (first, second) = ((index + 1) as u32, (next + 1) as u32);
                    // Counter-clockwise fan for the start cap, reversed for the end cap.
                    oriented(if upper {
                        [0, first, second]
                    } else {
                        [0, second, first]
                    })
                })
                .collect();
            faces.push(HelixFaceMesh {
                face_type: SURFACE_PLANE,
                vertices,
                normals: Vec::new(),
                triangles,
            });
        }
        faces
    }

    fn cap_geometry(&self, upper: bool) -> (f64, f64, f64, [f64; 3]) {
        let (span, z) = if upper {
            (self.upper_span, self.height)
        } else {
            (self.lower_span, 0.0)
        };
        let width = span.1 - span.0;
        let angle_span = (TAU / self.lead) * width;
        let inner = self.radius + self.x_min;
        let outer = self.radius + self.x_max;
        let mid_y = 0.5 * (span.0 + span.1);
        let mid_t = z - mid_y;
        let angle = self.angle_at(mid_t);
        let center = add(
            add(
                self.center,
                scale(self.radial_at(angle), 0.5 * (inner + outer)),
            ),
            scale(self.normal, z),
        );
        (angle_span, inner, outer, center)
    }

    pub fn mesh_faces(&self, deflection: f64) -> Vec<HelixFaceMesh> {
        let faces = match (self.circle_radius, &self.polygon) {
            (Some(profile_radius), _) => self.mesh_faces_circle(profile_radius, deflection),
            (None, Some(polygon)) => self.mesh_faces_polygon(polygon, deflection),
            (None, None) => self.mesh_faces_rectangle(deflection),
        };
        finalize_helix_faces(faces)
    }

    fn mesh_faces_circle(
        &self,
        profile_radius: f64,
        deflection: f64,
    ) -> Vec<HelixFaceMesh> {
        let outer_radius = self.radius + profile_radius;
        let per_turn = crate::mesh::circle_segments(outer_radius, deflection).max(1);
        let total_angle = TAU * self.height / self.lead;
        let slice_count = ((total_angle / (TAU / per_turn as f64)).ceil() as usize)
            .max(1)
            .min(4096);
        let m = crate::mesh::circle_segments(profile_radius, deflection).clamp(3, 512);
        let loop_point = |t: f64, index: usize| -> [f64; 3] {
            let phi = TAU * index as f64 / m as f64;
            self.point(
                t,
                profile_radius * phi.cos(),
                profile_radius * phi.sin(),
            )
        };
        let mut side_vertices = Vec::with_capacity((slice_count + 1) * m);
        for slice in 0..=slice_count {
            let t = self.height * slice as f64 / slice_count as f64;
            for index in 0..m {
                side_vertices.push(loop_point(t, index));
            }
        }
        let mut side_triangles = Vec::with_capacity(slice_count * m * 2);
        for slice in 0..slice_count {
            for index in 0..m {
                let next = (index + 1) % m;
                let a = (slice * m + index) as u32;
                let b = ((slice + 1) * m + index) as u32;
                let c = ((slice + 1) * m + next) as u32;
                let d = (slice * m + next) as u32;
                side_triangles.push([a, b, c]);
                side_triangles.push([a, c, d]);
            }
        }
        let lower_loop: Vec<[f64; 3]> = side_vertices[..m].to_vec();
        let upper_start = slice_count * m;
        let upper_loop: Vec<[f64; 3]> = side_vertices[upper_start..upper_start + m].to_vec();
        let lower_center = self.point(0.0, 0.0, 0.0);
        let upper_center = self.point(self.height, 0.0, 0.0);
        let mut lower_vertices = Vec::with_capacity(m + 1);
        lower_vertices.push(lower_center);
        lower_vertices.extend(lower_loop);
        let mut upper_vertices = Vec::with_capacity(m + 1);
        upper_vertices.push(upper_center);
        upper_vertices.extend(upper_loop);
        let mut lower_triangles = Vec::with_capacity(m);
        let mut upper_triangles = Vec::with_capacity(m);
        for index in 0..m {
            let next = (index + 1) % m;
            lower_triangles.push([0, (index + 1) as u32, (next + 1) as u32]);
            upper_triangles.push([0, (next + 1) as u32, (index + 1) as u32]);
        }
        vec![
            HelixFaceMesh {
                face_type: SURFACE_TORUS,
                vertices: side_vertices,
                normals: Vec::new(),
                triangles: side_triangles,
            },
            HelixFaceMesh {
                face_type: SURFACE_PLANE,
                vertices: lower_vertices,
                normals: Vec::new(),
                triangles: lower_triangles,
            },
            HelixFaceMesh {
                face_type: SURFACE_PLANE,
                vertices: upper_vertices,
                normals: Vec::new(),
                triangles: upper_triangles,
            },
        ]
    }

    fn mesh_faces_rectangle(&self, deflection: f64) -> Vec<HelixFaceMesh> {
        let outer_radius = self.radius + self.x_max;
        let per_turn = crate::mesh::circle_segments(outer_radius, deflection).max(1);
        let total_angle = TAU * self.height / self.lead;
        let slice_count = ((total_angle / (TAU / per_turn as f64)).ceil() as usize)
            .max(1)
            .min(4096);
        let max_width = (self.y_max - self.y_min).min(self.height).max(1.0e-9);
        let max_angle = TAU * max_width / self.lead;
        let arc_segments = ((per_turn as f64 * max_angle / TAU).ceil() as usize)
            .max(1)
            .min(512);
        let m = arc_segments;
        let loop_length = 2 * (m + 1);
        let inner = self.radius + self.x_min;
        let outer = self.radius + self.x_max;
        let boundary = |z: f64| -> Vec<[f64; 3]> {
            let y_low = self.y_min.max(z - self.height);
            let y_high = self.y_max.min(z);
            let base = add(self.center, scale(self.normal, z));
            let mut points = Vec::with_capacity(loop_length);
            let mut outers = Vec::with_capacity(m + 1);
            for index in 0..=m {
                let fraction = index as f64 / m as f64;
                let y = y_low + fraction * (y_high - y_low);
                let radial = self.radial_at(self.angle_at(z - y));
                points.push(add(base, scale(radial, inner)));
                outers.push(add(base, scale(radial, outer)));
            }
            points.extend(outers.into_iter().rev());
            points
        };
        let boundaries: Vec<Vec<[f64; 3]>> = (0..=slice_count)
            .map(|index| boundary(self.height * index as f64 / slice_count as f64))
            .collect();
        let mut side_vertices = Vec::with_capacity((slice_count + 1) * loop_length);
        for slice in &boundaries {
            side_vertices.extend_from_slice(slice);
        }
        let mut side_triangles = Vec::with_capacity(slice_count * loop_length * 2);
        for slice in 0..slice_count {
            for index in 0..loop_length {
                let next = (index + 1) % loop_length;
                let a = (slice * loop_length + index) as u32;
                let b = (slice * loop_length + next) as u32;
                let c = ((slice + 1) * loop_length + next) as u32;
                let d = ((slice + 1) * loop_length + index) as u32;
                // Split along b-d so each triangle spans one arc segment at a
                // single axial level; the a-c diagonal cuts across a whole
                // extra arc step on a tightly wound helix.
                side_triangles.push([a, b, d]);
                side_triangles.push([b, c, d]);
            }
        }
        let outer_index = |fraction_index: usize| 2 * m + 1 - fraction_index;
        let mut upper_triangles = Vec::with_capacity(m * 2);
        for index in 0..m {
            let inner0 = index;
            let inner1 = index + 1;
            let outer0 = outer_index(index);
            let outer1 = outer_index(index + 1);
            upper_triangles.push([inner0 as u32, inner1 as u32, outer1 as u32]);
            upper_triangles.push([inner0 as u32, outer1 as u32, outer0 as u32]);
        }
        let lower_triangles: Vec<[u32; 3]> = upper_triangles
            .iter()
            .map(|triangle| [triangle[0], triangle[2], triangle[1]])
            .collect();
        let faces = vec![
            HelixFaceMesh {
                face_type: SURFACE_TORUS,
                vertices: side_vertices,
                normals: Vec::new(),
                triangles: side_triangles,
            },
            HelixFaceMesh {
                face_type: SURFACE_PLANE,
                vertices: boundaries[0].clone(),
                normals: Vec::new(),
                triangles: lower_triangles,
            },
            HelixFaceMesh {
                face_type: SURFACE_PLANE,
                vertices: boundaries[slice_count].clone(),
                normals: Vec::new(),
                triangles: upper_triangles,
            },
        ];
        finalize_helix_faces(faces)
    }

    pub fn volume(&self) -> f64 {
        self.mass.volume
    }

    pub fn area(&self) -> f64 {
        self.mass.area
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.mass
    }

    fn support_point(&self, direction: [f64; 3]) -> [f64; 3] {
        const SAMPLES: usize = 4096;
        if let Some(profile_radius) = self.circle_radius {
            let mut best = self.point(0.0, 0.0, 0.0);
            let mut best_value = f64::NEG_INFINITY;
            for index in 0..=SAMPLES {
                let t = self.height * index as f64 / SAMPLES as f64;
                let angle = self.angle_at(t);
                let radial = self.radial_at(angle);
                let base = add(
                    self.center,
                    add(scale(radial, self.radius), scale(self.normal, t)),
                );
                let x_dir = dot(direction, radial);
                let y_dir = dot(direction, self.normal);
                let length = (x_dir * x_dir + y_dir * y_dir).sqrt();
                let point = if length > 1.0e-15 {
                    add(
                        base,
                        add(
                            scale(radial, profile_radius * x_dir / length),
                            scale(self.normal, profile_radius * y_dir / length),
                        ),
                    )
                } else {
                    base
                };
                let value = dot(direction, point);
                if value > best_value {
                    best_value = value;
                    best = point;
                }
            }
            return best;
        }
        if let Some(polygon) = &self.polygon {
            // The cross-section at each t is the convex polygon mapped
            // affinely, so the support point is always one of its vertices.
            let mut best = self.point(0.0, polygon[0][0], polygon[0][1]);
            let mut best_value = f64::NEG_INFINITY;
            for index in 0..=SAMPLES {
                let t = self.height * index as f64 / SAMPLES as f64;
                for vertex in polygon {
                    let point = self.point(t, vertex[0], vertex[1]);
                    let value = dot(direction, point);
                    if value > best_value {
                        best_value = value;
                        best = point;
                    }
                }
            }
            return best;
        }
        let mut best = self.point(0.0, self.x_min, 0.0);
        let mut best_value = f64::NEG_INFINITY;
        for index in 0..=SAMPLES {
            let t = self.height * index as f64 / SAMPLES as f64;
            let y_low = self.y_min.max(-t);
            let y_high = self.y_max.min(self.height - t);
            if y_high < y_low {
                continue;
            }
            let y = if dot(direction, self.normal) >= 0.0 {
                y_high
            } else {
                y_low
            };
            let radial = self.radial_at(self.angle_at(t));
            let x = if dot(direction, radial) >= 0.0 {
                self.x_max
            } else {
                self.x_min
            };
            let point = self.point(t, x, y);
            let value = dot(direction, point);
            if value > best_value {
                best_value = value;
                best = point;
            }
        }
        best
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.support_point(direction)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis in 0..3 {
            let mut unit = [0.0; 3];
            unit[axis] = 1.0;
            let local = rotation.transpose().mul_vec(unit);
            let high = self.support_point(local);
            let low = self.support_point(scale(local, -1.0));
            let high = rotation.mul_vec(high);
            let low = rotation.mul_vec(low);
            max[axis] = high[axis];
            min[axis] = low[axis];
        }
        Bounds::from_min_max(min, max)
    }

    pub fn fingerprint(&self) -> String {
        let canonical = if let Some(profile_radius) = self.circle_radius {
            json!({
                "kind": "helix_sweep",
                "center": self.center,
                "axis": self.normal,
                "u": self.u,
                "radius": self.radius,
                "lead": self.lead,
                "height": self.height,
                "handedness": self.handed,
                "start_angle": self.start_angle,
                "profile": {"kind": "circle", "radius": profile_radius},
            })
        } else if let Some(polygon) = &self.polygon {
            json!({
                "kind": "helix_sweep",
                "center": self.center,
                "axis": self.normal,
                "u": self.u,
                "radius": self.radius,
                "lead": self.lead,
                "height": self.height,
                "handedness": self.handed,
                "start_angle": self.start_angle,
                "profile": {"kind": "polygon", "points": polygon},
            })
        } else {
            json!({
                "kind": "helix_sweep",
                "center": self.center,
                "axis": self.normal,
                "u": self.u,
                "radius": self.radius,
                "lead": self.lead,
                "height": self.height,
                "handedness": self.handed,
                "start_angle": self.start_angle,
                "profile": [self.x_min, self.x_max, self.y_min, self.y_max],
            })
        };
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        match &self.polygon {
            Some(polygon) => polygon.len() + 2,
            None => 3,
        }
    }

    pub fn edge_count(&self) -> usize {
        0
    }

    pub fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        Vec::new()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        if self.polygon.is_some() {
            return self.polygon_infos[index.min(self.polygon_infos.len() - 1)].clone();
        }
        match index {
            0 => FaceInfo {
                surface_type: "TORUS",
                type_code: SURFACE_TORUS,
                area: self.side_area,
                perimeter: 0.0,
                curved_perimeter: 0.0,
                center: self.mass.centroid,
                normal: None,
                radius: None,
                bottom_radius: None,
                top_radius: None,
            },
            1 | 2 => {
                let upper = index == 2;
                if let Some(profile_radius) = self.circle_radius {
                    let (center, normal) = self.circle_cap_geometry(upper);
                    let circumference = TAU * profile_radius;
                    return FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: PI * profile_radius * profile_radius,
                        perimeter: circumference,
                        curved_perimeter: circumference,
                        center,
                        normal: Some(normal),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    };
                }
                let (angle_span, inner, outer, center) = self.cap_geometry(upper);
                let arcs = angle_span * (inner + outer);
                let area = self.cap_area(if upper {
                    self.upper_span.1 - self.upper_span.0
                } else {
                    self.lower_span.1 - self.lower_span.0
                });
                FaceInfo {
                    surface_type: "PLANE",
                    type_code: SURFACE_PLANE,
                    area,
                    perimeter: arcs + 2.0 * (outer - inner),
                    curved_perimeter: arcs,
                    center,
                    normal: Some(if upper {
                        self.normal
                    } else {
                        scale(self.normal, -1.0)
                    }),
                    radius: None,
                    bottom_radius: None,
                    top_radius: None,
                }
            }
            _ => self.face_info(0),
        }
    }

    pub fn edge_info(&self, _index: usize) -> EdgeInfo {
        EdgeInfo {
            curve_type: "LINE",
            type_code: 0,
            length: 0.0,
            center: self.center,
            radius: None,
        }
    }

    fn cap_points(&self, upper: bool) -> Vec<[f64; 3]> {
        let (span, z) = if upper {
            (self.upper_span, self.height)
        } else {
            (self.lower_span, 0.0)
        };
        let inner = self.radius + self.x_min;
        let outer = self.radius + self.x_max;
        let base = add(self.center, scale(self.normal, z));
        let samples = 64usize;
        let mut points = Vec::with_capacity((samples + 1) * 2);
        for index in 0..=samples {
            let fraction = index as f64 / samples as f64;
            let y = span.0 + fraction * (span.1 - span.0);
            let radial = self.radial_at(self.angle_at(z - y));
            points.push(add(base, scale(radial, inner)));
            points.push(add(base, scale(radial, outer)));
        }
        points
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if let Some(polygon) = &self.polygon {
            let edges = polygon.len();
            if index >= edges {
                return Bounds::from_points(
                    self.polygon_cap_points(polygon, index > edges)
                        .into_iter()
                        .map(|point| rotation.mul_vec(point)),
                );
            }
            // Side face: bound the swept edge by sampling its two end curves.
            let a = polygon[index];
            let b = polygon[(index + 1) % edges];
            let total_angle = TAU * self.height / self.lead;
            let samples = ((total_angle / (TAU / 64.0)).ceil() as usize).clamp(1, 4096);
            let mut points = Vec::with_capacity((samples + 1) * 2);
            for step in 0..=samples {
                let t = self.height * step as f64 / samples as f64;
                points.push(rotation.mul_vec(self.point(t, a[0], a[1])));
                points.push(rotation.mul_vec(self.point(t, b[0], b[1])));
            }
            return Bounds::from_points(points.into_iter());
        }
        if index == 0 {
            return self.rotated_bounds(rotation);
        }
        let upper = index == 2;
        if let Some(profile_radius) = self.circle_radius {
            let (center, normal) = self.circle_cap_geometry(upper);
            return disk_bounds(center, normal, profile_radius, rotation);
        }
        Bounds::from_points(
            self.cap_points(upper)
                .into_iter()
                .map(|point| rotation.mul_vec(point)),
        )
    }

    pub fn edge_rotated_bounds(&self, _index: usize, rotation: Mat3) -> Bounds {
        self.rotated_bounds(rotation)
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        if let Some(polygon) = &self.polygon {
            let edges = polygon.len();
            let mut roles = Vec::with_capacity(edges + 2);
            for index in 0..edges {
                let name = if index == 0 {
                    format!("{}/side", self.feature_id)
                } else {
                    format!("{}/side_{}", self.feature_id, index)
                };
                roles.push((name, index));
            }
            roles.push((format!("{}/start", self.feature_id), edges));
            roles.push((format!("{}/end", self.feature_id), edges + 1));
            return roles;
        }
        vec![
            (format!("{}/side", self.feature_id), 0),
            (format!("{}/start", self.feature_id), 1),
            (format!("{}/end", self.feature_id), 2),
        ]
    }
}

fn finalize_helix_faces(mut faces: Vec<HelixFaceMesh>) -> Vec<HelixFaceMesh> {
    let mut signed_volume = 0.0;
    for face in &faces {
        for triangle in &face.triangles {
            let a = face.vertices[triangle[0] as usize];
            let b = face.vertices[triangle[1] as usize];
            let c = face.vertices[triangle[2] as usize];
            signed_volume += dot(a, cross(b, c)) / 6.0;
        }
    }
    if signed_volume < 0.0 {
        for face in &mut faces {
            for triangle in &mut face.triangles {
                triangle.swap(1, 2);
            }
        }
    }
    // Helically sheared triangles have rapidly turning smooth normals;
    // emit flat triangle normals so every facet keeps its outward winding.
    for face in &mut faces {
        let source_vertices = std::mem::take(&mut face.vertices);
        let source_triangles = std::mem::take(&mut face.triangles);
        let mut vertices = Vec::with_capacity(source_triangles.len() * 3);
        let mut normals = Vec::with_capacity(source_triangles.len() * 3);
        let mut triangles = Vec::with_capacity(source_triangles.len());
        for triangle in source_triangles {
            let a = source_vertices[triangle[0] as usize];
            let b = source_vertices[triangle[1] as usize];
            let c = source_vertices[triangle[2] as usize];
            let normal = cross(sub(b, a), sub(c, a));
            let length = dot(normal, normal).sqrt();
            let normal = if length > 1.0e-15 {
                scale(normal, 1.0 / length)
            } else {
                [0.0, 0.0, 1.0]
            };
            let base = vertices.len() as u32;
            vertices.extend_from_slice(&[a, b, c]);
            normals.extend_from_slice(&[normal, normal, normal]);
            triangles.push([base, base + 1, base + 2]);
        }
        face.vertices = vertices;
        face.normals = normals;
        face.triangles = triangles;
    }
    faces
}

#[derive(Clone, Debug)]
pub struct LoftSection {
    pub t: f64,
    pub radius: f64,
}

/// One profile section of a general (non-coaxial or non-circular) loft.
#[derive(Clone, Debug)]
pub struct LoftProfileSection {
    pub profile: Profile,
    pub at: [f64; 3],
    pub rotation_degrees: f64,
    pub scale: f64,
    pub alignment_center: bool,
    pub center: Option<[f64; 2]>,
}

#[derive(Clone, Debug)]
pub struct SectionLoftFace {
    pub surface_type: u32,
    pub area: f64,
    pub perimeter: f64,
    pub center: [f64; 3],
    pub normal: Option<[f64; 3]>,
    pub vertices: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Piecewise-linear solid lofted through matched closed section rings.
#[derive(Clone, Debug)]
pub struct SectionLoft {
    pub rings: Vec<Vec<[f64; 3]>>,
    pub faces: Vec<SectionLoftFace>,
    pub edges: Vec<([f64; 3], [f64; 3])>,
    pub mass: MassProperties,
}

impl SectionLoft {
    fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for ring in &self.rings {
            for point in ring {
                let rotated = rotation.mul_vec(*point);
                for axis in 0..3 {
                    min[axis] = min[axis].min(rotated[axis]);
                    max[axis] = max[axis].max(rotated[axis]);
                }
            }
        }
        Bounds::from_min_max(min, max)
    }

    fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let mut best = [0.0; 3];
        let mut best_value = f64::NEG_INFINITY;
        for ring in &self.rings {
            for point in ring {
                let value = dot(*point, direction);
                if value > best_value {
                    best_value = value;
                    best = *point;
                }
            }
        }
        best
    }

    fn fingerprint(&self) -> String {
        let rings: Vec<Vec<Value>> = self
            .rings
            .iter()
            .map(|ring| ring.iter().map(|p| json!([p[0], p[1], p[2]])).collect())
            .collect();
        let canonical = json!({"kind": "loft_sections", "rings": rings});
        sha256_hex(canonical.to_string().as_bytes())
    }
}

#[derive(Clone, Debug)]
pub struct LoftShape {
    pub base: [f64; 3],
    pub axis: [f64; 3],
    pub sections: Vec<LoftSection>,
    pub feature_id: String,
    pub general: Option<SectionLoft>,
}

impl LoftShape {
    pub fn new(
        sections: &[([f64; 3], f64)],
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if sections.len() < 2 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft needs at least two sections"),
            )
            .feature(feature_id));
        }
        let first = sections[0].0;
        let last_center = sections[sections.len() - 1].0;
        let span = sub(last_center, first);
        let total = distance(first, last_center);
        if total <= 1.0e-9 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft sections must span a non-zero axis"),
            )
            .feature(feature_id));
        }
        let axis = scale(span, 1.0 / total);
        let mut values = Vec::with_capacity(sections.len());
        let mut previous_t = f64::NEG_INFINITY;
        for (center, radius) in sections {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!("Feature `{feature_id}` loft circular sections need positive radii"),
                )
                .feature(feature_id));
            }
            let delta = sub(*center, first);
            let t = dot(delta, axis);
            let perpendicular = sub(delta, scale(axis, t));
            if dot(perpendicular, perpendicular).sqrt() > 1.0e-6 {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` loft supports only coaxial circular sections"
                    ),
                )
                .feature(feature_id));
            }
            if t <= previous_t + 1.0e-9 {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!(
                        "Feature `{feature_id}` loft circular sections must advance monotonically along their axis"
                    ),
                )
                .feature(feature_id));
            }
            previous_t = t;
            values.push(LoftSection { t, radius: *radius });
        }
        if (values[0].t).abs() > 1.0e-7 || (values[values.len() - 1].t - total).abs() > 1.0e-7 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft sections have inconsistent origins"),
            )
            .feature(feature_id));
        }
        Ok(Self {
            base: first,
            axis,
            sections: values,
            feature_id: feature_id.to_owned(),
            general: None,
        })
    }

    pub fn new_profiles(
        sections: &[LoftProfileSection],
        guide: Option<&[[f64; 3]]>,
        guide_steps: usize,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if sections.len() < 2 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft needs at least two sections"),
            )
            .feature(feature_id));
        }
        let first = sections[0].at;
        let last = sections[sections.len() - 1].at;
        if distance(first, last) <= 1.0e-9 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft sections must span a non-zero axis"),
            )
            .feature(feature_id));
        }
        for (index, section) in sections.iter().enumerate() {
            if !section.profile.holes.is_empty() {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` loft section {index} has inner loops; only single outer profile loops are supported by the candidate kernel"
                    ),
                )
                .feature(feature_id));
            }
            if !section.scale.is_finite() || section.scale <= 0.0 {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!("Feature `{feature_id}` loft section scale must be positive"),
                )
                .feature(feature_id));
            }
        }
        if let Some(guide) = guide {
            if guide.len() < 2 {
                return Err(WorkerError::invalid_parameter(
                    "guide",
                    format!("Feature `{feature_id}` loft guide needs at least two points"),
                )
                .feature(feature_id));
            }
            if distance(guide[0], first) > 1.0e-6
                || distance(guide[guide.len() - 1], last) > 1.0e-6
            {
                return Err(WorkerError::invalid_parameter(
                    "guide",
                    format!(
                        "Feature `{feature_id}` loft guide endpoints must match the first and last section origins"
                    ),
                )
                .feature(feature_id));
            }
        }
        let base_rings: Vec<Vec<[f64; 3]>> = if let Some(rings) = vertex_matched_rings(sections) {
            rings
        } else {
        // Collect every section vertex breakpoint so corners stay exact and
        // all rings share one correspondence parameterization.
        let mut breaks = vec![0.0, 1.0];
        for section in sections {
            let segments = &section.profile.outer.segments;
            let total: f64 = segments.iter().map(|segment| segment.length()).sum();
            if total <= 1.0e-12 {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!("Feature `{feature_id}` loft section profile encloses no area"),
                )
                .feature(feature_id));
            }
            let mut cumulative = 0.0;
            for segment in segments {
                cumulative += segment.length();
                breaks.push((cumulative / total).clamp(0.0, 1.0));
            }
        }
        breaks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut unique_breaks: Vec<f64> = Vec::new();
        for value in breaks {
            if unique_breaks
                .last()
                .is_none_or(|last| (value - last).abs() > 1.0e-9)
            {
                unique_breaks.push(value);
            }
        }
        if unique_breaks.first().copied().unwrap_or(0.0) > 1.0e-9 {
            unique_breaks.insert(0, 0.0);
        }
        if unique_breaks.last().copied().unwrap_or(1.0) < 1.0 - 1.0e-9 {
            unique_breaks.push(1.0);
        }
        let subdiv = 32usize;
        let mut parameters = Vec::new();
        for pair in unique_breaks.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if b - a <= 1.0e-12 {
                continue;
            }
            for step in 0..subdiv {
                parameters.push(a + (b - a) * step as f64 / subdiv as f64);
            }
        }
        if parameters.len() < 3 {
            return Err(WorkerError::invalid_parameter(
                "sections",
                format!("Feature `{feature_id}` loft section profiles need a closed boundary"),
            )
            .feature(feature_id));
        }

        sections
            .iter()
            .map(|section| build_profile_ring(section, &parameters))
            .collect::<Vec<_>>()
        };

        let mut rings: Vec<Vec<[f64; 3]>> = Vec::new();
        if let Some(guide) = guide {
            let steps = guide_steps.max(1);
            let chords: Vec<f64> = sections
                .windows(2)
                .map(|pair| distance(pair[0].at, pair[1].at))
                .collect();
            let total_chord: f64 = chords.iter().sum();
            if total_chord <= 1.0e-12 {
                return Err(WorkerError::invalid_parameter(
                    "sections",
                    format!("Feature `{feature_id}` loft sections have no span along the guide"),
                )
                .feature(feature_id));
            }
            let mut cumulative_chord = 0.0;
            for pair_index in 0..sections.len() - 1 {
                let a = &base_rings[pair_index];
                let b = &base_rings[pair_index + 1];
                let center_a = sections[pair_index].at;
                let center_b = sections[pair_index + 1].at;
                let chord = chords[pair_index];
                if pair_index == 0 {
                    rings.push(a.clone());
                }
                for step in 1..steps {
                    let t = step as f64 / steps as f64;
                    let linear_center = [
                        center_a[0] + (center_b[0] - center_a[0]) * t,
                        center_a[1] + (center_b[1] - center_a[1]) * t,
                        center_a[2] + (center_b[2] - center_a[2]) * t,
                    ];
                    let fraction = (cumulative_chord + chord * t) / total_chord;
                    let guide_center = polyline_point(guide, fraction);
                    let delta = sub(guide_center, linear_center);
                    let ring: Vec<[f64; 3]> = a
                        .iter()
                        .zip(b.iter())
                        .map(|(p0, p1)| {
                            let interpolated = [
                                p0[0] + (p1[0] - p0[0]) * t,
                                p0[1] + (p1[1] - p0[1]) * t,
                                p0[2] + (p1[2] - p0[2]) * t,
                            ];
                            add(interpolated, delta)
                        })
                        .collect();
                    rings.push(ring);
                }
                rings.push(b.clone());
                cumulative_chord += chord;
            }
        } else {
            rings = base_rings;
        }

        let section_loft = build_section_loft(rings, feature_id)?;
        let axis = normalize(sub(last, first));
        Ok(Self {
            base: first,
            axis,
            sections: Vec::new(),
            feature_id: feature_id.to_owned(),
            general: Some(section_loft),
        })
    }

    /// The same general loft through replacement rings (same count and
    /// sample layout), e.g. after healing them against another solid.
    pub(crate) fn from_rings(
        loft: &Self,
        rings: Vec<Vec<[f64; 3]>>,
    ) -> Result<Self, WorkerError> {
        Ok(Self {
            base: loft.base,
            axis: loft.axis,
            sections: loft.sections.clone(),
            feature_id: loft.feature_id.clone(),
            general: Some(build_section_loft(rings, &loft.feature_id)?),
        })
    }

    pub fn general(&self) -> Option<&SectionLoft> {
        self.general.as_ref()
    }

    pub fn basis(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        orthonormal_basis(self.axis)
    }

    pub fn section_center(&self, index: usize) -> [f64; 3] {
        add(self.base, scale(self.axis, self.sections[index].t))
    }

    pub fn volume(&self) -> f64 {
        if let Some(general) = &self.general {
            return general.mass.volume;
        }
        let mut volume = 0.0;
        for pair in self.sections.windows(2) {
            let (r0, r1) = (pair[0].radius, pair[1].radius);
            let h = pair[1].t - pair[0].t;
            volume += PI * h * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
        }
        volume
    }

    pub fn area(&self) -> f64 {
        if let Some(general) = &self.general {
            return general.mass.area;
        }
        let mut area = 0.0;
        let first = self.sections[0].radius;
        let last = self.sections[self.sections.len() - 1].radius;
        area += PI * first * first + PI * last * last;
        for pair in self.sections.windows(2) {
            let (r0, r1) = (pair[0].radius, pair[1].radius);
            let h = pair[1].t - pair[0].t;
            let slant = (h * h + (r1 - r0) * (r1 - r0)).sqrt();
            area += PI * (r0 + r1) * slant;
        }
        area
    }

    pub fn mass_properties(&self) -> MassProperties {
        if let Some(general) = &self.general {
            return general.mass;
        }
        let (u, v, d) = self.basis();
        let mut parts = Vec::new();
        for (index, pair) in self.sections.windows(2).enumerate() {
            let (r0, r1) = (pair[0].radius, pair[1].radius);
            let h = pair[1].t - pair[0].t;
            let delta_r = r1 - r0;
            let sum_r2 = r0 * r0 + r0 * r1 + r1 * r1;
            let volume = PI * h * sum_r2 / 3.0;
            let slant = (h * h + delta_r * delta_r).sqrt();
            let area = PI * (r0 + r1) * slant;
            let factor = (r0 * r0 + 2.0 * r0 * r1 + 3.0 * r1 * r1) / (4.0 * sum_r2);
            let start = self.section_center(index);
            let centroid = add(start, scale(d, h * factor));
            let i2 = sum_r2 / 3.0;
            let i1 = r0 * r0 / 2.0 + 2.0 * r0 * delta_r / 3.0 + delta_r * delta_r / 4.0;
            let iz2 = r0 * r0 / 3.0 + r0 * delta_r / 2.0 + delta_r * delta_r / 5.0;
            let r4 = r0.powi(4)
                + 2.0 * r0.powi(3) * delta_r
                + 2.0 * r0 * r0 * delta_r * delta_r
                + r0 * delta_r.powi(3)
                + delta_r.powi(4) / 5.0;
            let j_axis = PI * h * r4 / 2.0;
            let transverse = j_axis / 2.0 + PI * h.powi(3) * (iz2 - i1 * i1 / i2);
            let local = [
                [transverse, 0.0, 0.0],
                [0.0, transverse, 0.0],
                [0.0, 0.0, j_axis],
            ];
            parts.push(MassProperties {
                volume,
                area,
                centroid,
                inertia: inertia_to_world(local, u, v, d),
            });
        }
        let combined = combine_mass(&parts);
        MassProperties {
            area: self.area(),
            ..combined
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        if let Some(general) = &self.general {
            return general.rotated_bounds(rotation);
        }
        let dr = rotation.mul_vec(self.axis);
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for (index, section) in self.sections.iter().enumerate() {
            let center = rotation.mul_vec(self.section_center(index));
            for axis_index in 0..3 {
                let radial = (1.0 - dr[axis_index] * dr[axis_index]).max(0.0).sqrt();
                let extent = section.radius * radial;
                min[axis_index] = min[axis_index].min(center[axis_index] - extent);
                max[axis_index] = max[axis_index].max(center[axis_index] + extent);
            }
        }
        Bounds::from_min_max(min, max)
    }

    pub fn fingerprint(&self) -> String {
        if let Some(general) = &self.general {
            return general.fingerprint();
        }
        let sections: Vec<_> = self
            .sections
            .iter()
            .map(|section| json!({"t": section.t, "radius": section.radius}))
            .collect();
        let canonical = json!({
            "kind": "loft",
            "base": self.base,
            "axis": self.axis,
            "sections": sections,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        if let Some(general) = &self.general {
            return general.faces.len();
        }
        2 + self.sections.len() - 1
    }

    pub fn edge_count(&self) -> usize {
        if let Some(general) = &self.general {
            return general.edges.len();
        }
        2
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        if let Some(general) = &self.general {
            let face = &general.faces[index];
            return FaceInfo {
                surface_type: if face.surface_type == SURFACE_CONE {
                    "CONE"
                } else {
                    "PLANE"
                },
                type_code: face.surface_type,
                area: face.area,
                perimeter: face.perimeter,
                curved_perimeter: 0.0,
                center: face.center,
                normal: face.normal,
                radius: None,
                bottom_radius: None,
                top_radius: None,
            };
        }
        let first_radius = self.sections[0].radius;
        let last_index = self.sections.len() - 1;
        let last_radius = self.sections[last_index].radius;
        let d = self.axis;
        if index == 0 {
            let circle = 2.0 * PI * first_radius;
            return FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * first_radius * first_radius,
                perimeter: circle,
                curved_perimeter: circle,
                center: self.section_center(0),
                normal: Some(scale(d, -1.0)),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            };
        }
        if index == 1 {
            let circle = 2.0 * PI * last_radius;
            return FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * last_radius * last_radius,
                perimeter: circle,
                curved_perimeter: circle,
                center: self.section_center(last_index),
                normal: Some(d),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            };
        }
        let pair_index = index - 2;
        let pair = &self.sections[pair_index..=pair_index + 1];
        let (r0, r1) = (pair[0].radius, pair[1].radius);
        let h = pair[1].t - pair[0].t;
        let slant = (h * h + (r1 - r0) * (r1 - r0)).sqrt();
        let total = r0 + r1;
        let factor = if total > 0.0 {
            (r0 + 2.0 * r1) / (3.0 * total)
        } else {
            0.5
        };
        let center = add(self.section_center(pair_index), scale(d, h * factor));
        let perimeter = 2.0 * PI * total;
        FaceInfo {
            surface_type: "CONE",
            type_code: SURFACE_CONE,
            area: PI * total * slant,
            perimeter,
            curved_perimeter: perimeter,
            center,
            normal: None,
            radius: None,
            bottom_radius: Some(r0),
            top_radius: Some(r1),
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if let Some(general) = &self.general {
            return Bounds::from_points(
                general.faces[index]
                    .vertices
                    .iter()
                    .map(|point| rotation.mul_vec(*point)),
            );
        }
        let last_index = self.sections.len() - 1;
        if index == 0 {
            return disk_bounds(
                self.section_center(0),
                scale(self.axis, -1.0),
                self.sections[0].radius,
                rotation,
            );
        }
        if index == 1 {
            return disk_bounds(
                self.section_center(last_index),
                self.axis,
                self.sections[last_index].radius,
                rotation,
            );
        }
        let pair_index = index - 2;
        let a = disk_bounds(
            self.section_center(pair_index),
            self.axis,
            self.sections[pair_index].radius,
            rotation,
        );
        let b = disk_bounds(
            self.section_center(pair_index + 1),
            self.axis,
            self.sections[pair_index + 1].radius,
            rotation,
        );
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for axis_index in 0..3 {
            min[axis_index] = a.min[axis_index].min(b.min[axis_index]);
            max[axis_index] = a.max[axis_index].max(b.max[axis_index]);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn edge_geometries(&self) -> Vec<EdgeGeometry3D> {
        if let Some(general) = &self.general {
            return general
                .edges
                .iter()
                .map(|(start, end)| EdgeGeometry3D::Line {
                    start: *start,
                    end: *end,
                })
                .collect();
        }
        let (u, v, _) = self.basis();
        let last_index = self.sections.len() - 1;
        vec![
            EdgeGeometry3D::Arc {
                center: self.section_center(0),
                e1: u,
                e2: v,
                radius: self.sections[0].radius,
                start_angle: 0.0,
                sweep: TAU,
            },
            EdgeGeometry3D::Arc {
                center: self.section_center(last_index),
                e1: u,
                e2: v,
                radius: self.sections[last_index].radius,
                start_angle: 0.0,
                sweep: TAU,
            },
        ]
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        if let Some(general) = &self.general {
            let (a, b) = general.edges[index];
            return EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: distance(a, b),
                center: scale(add(a, b), 0.5),
                radius: None,
            };
        }
        let geometry = self.edge_geometries()[index].clone();
        EdgeInfo {
            curve_type: geometry.curve_type(),
            type_code: CURVE_CIRCLE,
            length: geometry.length(),
            center: geometry.center(),
            radius: geometry.radius(),
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.edge_geometries()[index].rotated_bounds(rotation)
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        if let Some(general) = &self.general {
            return general.support_local(direction);
        }
        let axial = dot(direction, self.axis);
        let radial_part = sub(direction, scale(self.axis, axial));
        let radial_len = dot(radial_part, radial_part).sqrt();
        let radial_dir = if radial_len > 0.0 {
            scale(radial_part, 1.0 / radial_len)
        } else {
            [0.0; 3]
        };
        let mut best_center = self.section_center(0);
        let mut best_value = f64::NEG_INFINITY;
        for (index, section) in self.sections.iter().enumerate() {
            let center = self.section_center(index);
            let value = dot(center, direction) + section.radius * radial_len;
            if value > best_value {
                best_value = value;
                best_center = add(center, scale(radial_dir, section.radius));
            }
        }
        best_center
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = vec![
            (format!("{}/start", self.feature_id), 0usize),
            (format!("{}/end", self.feature_id), 1usize),
        ];
        for index in 2..self.face_count() {
            roles.push((format!("{}/side", self.feature_id), index));
        }
        roles
    }
}

/// Samples per profile edge in a section ring.
const LOFT_EDGE_SAMPLES: usize = 32;

/// Rings for sections that are all polygons with the same number of edges:
/// vertex `k` of every section corresponds, as in a CAD ruled loft through
/// matching polylines, and each edge is sampled uniformly. Arc-length
/// correspondence would instead tie a corner of one section to the middle of
/// an edge of the next, twisting every face. `None` when sections differ in
/// edge count or have curved edges; those keep arc-length correspondence.
fn vertex_matched_rings(sections: &[LoftProfileSection]) -> Option<Vec<Vec<[f64; 3]>>> {
    let edges = sections.first()?.profile.outer.segments.len();
    let matched = edges >= 3
        && sections.iter().all(|section| {
            let segments = &section.profile.outer.segments;
            segments.len() == edges
                && segments
                    .iter()
                    .all(|segment| matches!(segment, crate::profile::ProfileSegment::Line { .. }))
                && segments.iter().map(|segment| segment.length()).sum::<f64>() > 1.0e-12
        });
    if !matched {
        return None;
    }
    let rings = sections
        .iter()
        .map(|section| {
            let segments = &section.profile.outer.segments;
            let total: f64 = segments.iter().map(|segment| segment.length()).sum();
            let mut cumulative = 0.0;
            let mut parameters = Vec::with_capacity(edges * LOFT_EDGE_SAMPLES);
            for segment in segments {
                let length = segment.length();
                for step in 0..LOFT_EDGE_SAMPLES {
                    parameters.push(
                        (cumulative + length * step as f64 / LOFT_EDGE_SAMPLES as f64) / total,
                    );
                }
                cumulative += length;
            }
            build_profile_ring(section, &parameters)
        })
        .collect();
    Some(rings)
}

fn build_profile_ring(section: &LoftProfileSection, parameters: &[f64]) -> Vec<[f64; 3]> {
    let segments = &section.profile.outer.segments;
    let total: f64 = segments.iter().map(|segment| segment.length()).sum();
    let (min, max) = section.profile.bounds_2d();
    let bbox_center = [0.5 * (min[0] + max[0]), 0.5 * (min[1] + max[1])];
    let pivot = section.center.unwrap_or(if section.alignment_center {
        bbox_center
    } else {
        [0.0, 0.0]
    });
    let target = if section.alignment_center {
        [section.at[0], section.at[1]]
    } else {
        [section.at[0] + pivot[0], section.at[1] + pivot[1]]
    };
    let rotation = Mat3::from_euler_degrees([0.0, 0.0, section.rotation_degrees]);
    let map_local = |p: [f64; 2]| -> [f64; 3] {
        let scaled = [
            (p[0] - pivot[0]) * section.scale,
            (p[1] - pivot[1]) * section.scale,
            0.0,
        ];
        rotation.mul_vec(scaled)
    };
    parameters
        .iter()
        .map(|s| {
            let target_s = if *s >= 1.0 {
                total
            } else {
                s.rem_euclid(1.0) * total
            };
            let mut cumulative = 0.0;
            let mut local = [0.0; 2];
            for (index, segment) in segments.iter().enumerate() {
                let length = segment.length();
                if target_s <= cumulative + length + 1.0e-12 || index + 1 == segments.len() {
                    let t = if length > 0.0 {
                        ((target_s - cumulative) / length).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    local = segment.point_at(t);
                    break;
                }
                cumulative += length;
            }
            let mapped = map_local(local);
            [
                target[0] + mapped[0],
                target[1] + mapped[1],
                section.at[2],
            ]
        })
        .collect()
}

fn polyline_point(points: &[[f64; 3]], fraction: f64) -> [f64; 3] {
    if points.is_empty() {
        return [0.0; 3];
    }
    if points.len() == 1 {
        return points[0];
    }
    let lengths: Vec<f64> = points
        .windows(2)
        .map(|pair| distance(pair[0], pair[1]))
        .collect();
    let total: f64 = lengths.iter().sum();
    if total <= 1.0e-12 {
        return points[0];
    }
    let target = fraction.clamp(0.0, 1.0) * total;
    let mut cumulative = 0.0;
    for (index, length) in lengths.iter().enumerate() {
        if target <= cumulative + length || index + 1 == lengths.len() {
            let t = if *length > 0.0 {
                ((target - cumulative) / length).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let a = points[index];
            let b = points[index + 1];
            return [
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            ];
        }
        cumulative += length;
    }
    *points.last().unwrap()
}

fn ring_perimeter(ring: &[[f64; 3]]) -> f64 {
    let mut perimeter = 0.0;
    for index in 0..ring.len() {
        perimeter += distance(ring[index], ring[(index + 1) % ring.len()]);
    }
    perimeter
}

fn ring_normal(ring: &[[f64; 3]]) -> [f64; 3] {
    let mut normal = [0.0; 3];
    for index in 0..ring.len() {
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
        normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
        normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    normalize(normal)
}

fn finalize_loft_face(
    surface_type: u32,
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[u32; 3]>,
    perimeter: f64,
    normal: Option<[f64; 3]>,
) -> SectionLoftFace {
    let mut normals = vec![[0.0; 3]; vertices.len()];
    let mut area = 0.0;
    let mut center = [0.0; 3];
    for triangle in &triangles {
        let a = vertices[triangle[0] as usize];
        let b = vertices[triangle[1] as usize];
        let c = vertices[triangle[2] as usize];
        let cross_value = cross(sub(b, a), sub(c, a));
        let triangle_area = 0.5 * dot(cross_value, cross_value).sqrt();
        area += triangle_area;
        for corner in triangle {
            let index = *corner as usize;
            for axis in 0..3 {
                normals[index][axis] += cross_value[axis];
            }
        }
        for axis in 0..3 {
            center[axis] += triangle_area * (a[axis] + b[axis] + c[axis]) / 3.0;
        }
    }
    if area > 0.0 {
        center = scale(center, 1.0 / area);
    }
    for value in &mut normals {
        *value = normalize(*value);
    }
    SectionLoftFace {
        surface_type,
        area,
        perimeter,
        center,
        normal,
        vertices,
        normals,
        triangles,
    }
}

fn build_section_loft(
    rings: Vec<Vec<[f64; 3]>>,
    feature_id: &str,
) -> Result<SectionLoft, WorkerError> {
    if rings.len() < 2 {
        return Err(WorkerError::invalid_parameter(
            "sections",
            format!("Feature `{feature_id}` loft needs at least two sections"),
        )
        .feature(feature_id));
    }
    let count = rings[0].len();
    if count < 3 || rings.iter().any(|ring| ring.len() != count) {
        return Err(WorkerError::invalid_parameter(
            "sections",
            format!("Feature `{feature_id}` loft section profiles need matching closed boundaries"),
        )
        .feature(feature_id));
    }
    let last_index = rings.len() - 1;
    let first_normal = scale(ring_normal(&rings[0]), -1.0);
    let last_normal = ring_normal(&rings[last_index]);
    let mut faces = Vec::new();
    // Start cap.
    {
        let vertices = rings[0].clone();
        let mut triangles = Vec::new();
        for index in 1..count - 1 {
            triangles.push([0, (index + 1) as u32, index as u32]);
        }
        faces.push(finalize_loft_face(
            SURFACE_PLANE,
            vertices,
            triangles,
            ring_perimeter(&rings[0]),
            Some(first_normal),
        ));
    }
    // End cap.
    {
        let vertices = rings[last_index].clone();
        let mut triangles = Vec::new();
        for index in 1..count - 1 {
            triangles.push([0, index as u32, (index + 1) as u32]);
        }
        faces.push(finalize_loft_face(
            SURFACE_PLANE,
            vertices,
            triangles,
            ring_perimeter(&rings[last_index]),
            Some(last_normal),
        ));
    }
    // Side bands.
    for interval in 0..rings.len() - 1 {
        let lower = &rings[interval];
        let upper = &rings[interval + 1];
        let mut vertices = Vec::with_capacity(count * 2);
        vertices.extend_from_slice(lower);
        vertices.extend_from_slice(upper);
        let mut triangles = Vec::with_capacity(count * 2);
        for index in 0..count {
            let next = (index + 1) % count;
            let b_i = index as u32;
            let b_j = next as u32;
            let t_i = (count + index) as u32;
            let t_j = (count + next) as u32;
            triangles.push([b_i, b_j, t_j]);
            triangles.push([b_i, t_j, t_i]);
        }
        let perimeter = ring_perimeter(lower) + ring_perimeter(upper);
        faces.push(finalize_loft_face(
            SURFACE_PLANE,
            vertices,
            triangles,
            perimeter,
            None,
        ));
    }
    let compute_mass = |faces: &[SectionLoftFace]| {
        let mesh_faces: Vec<HelixFaceMesh> = faces
            .iter()
            .map(|face| HelixFaceMesh {
                face_type: face.surface_type,
                vertices: face.vertices.clone(),
                normals: face.normals.clone(),
                triangles: face.triangles.clone(),
            })
            .collect();
        mesh_mass_properties(&mesh_faces)
    };
    let mut mass = compute_mass(&faces);
    if mass.volume < 0.0 {
        for face in &mut faces {
            for triangle in &mut face.triangles {
                triangle.swap(1, 2);
            }
            for normal in &mut face.normals {
                *normal = scale(*normal, -1.0);
            }
            if let Some(normal) = &mut face.normal {
                *normal = scale(*normal, -1.0);
            }
        }
        mass = compute_mass(&faces);
    }
    if !mass.volume.is_finite() || mass.volume.abs() <= 1.0e-12 {
        return Err(WorkerError::invalid_parameter(
            "sections",
            format!("Feature `{feature_id}` loft sections enclose no volume"),
        )
        .feature(feature_id));
    }
    let mut edges = Vec::new();
    for ring in [&rings[0], &rings[last_index]] {
        for index in 0..count {
            edges.push((ring[index], ring[(index + 1) % count]));
        }
    }
    Ok(SectionLoft {
        rings,
        faces,
        edges,
        mass,
    })
}

/// Sample a circle on an arbitrary orthonormal frame; shared by mesh builders.
pub fn sample_circle(
    center: [f64; 3],
    radius: f64,
    u: [f64; 3],
    v: [f64; 3],
    theta: f64,
) -> [f64; 3] {
    circle_point(center, radius, u, v, theta)
}

pub fn sample_radial(u: [f64; 3], v: [f64; 3], theta: f64) -> [f64; 3] {
    radial_dir(u, v, theta)
}

pub fn orthonormal_frame(direction: [f64; 3]) -> ([f64; 3], [f64; 3], [f64; 3]) {
    orthonormal_basis(direction)
}
