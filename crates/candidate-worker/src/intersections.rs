//! Analytic convex intersections needed by M5: a centred cube intersected
//! with a sphere (B9) and two perpendicular finite cylinders whose crossing
//! point and lengths cover the common solid (B10/B11).
use crate::WorkerError;
use crate::geometry::{Bounds, BoxShape, MassProperties, Mat3, add, dot, scale, sha256_hex};
use crate::primitives::{
    Axis, CURVE_CIRCLE, CylinderShape, EdgeInfo, FaceInfo, SURFACE_CYLINDER, SURFACE_PLANE,
    SURFACE_SPHERE, SphereShape, disk_bounds,
};
use serde_json::json;
use std::f64::consts::PI;

#[derive(Clone, Debug)]
pub struct BoxSphereIntersectionShape {
    pub center: [f64; 3],
    pub half_extent: f64,
    pub radius: f64,
    pub box_feature_id: String,
    pub sphere_feature_id: String,
    pub feature_id: String,
}

impl BoxSphereIntersectionShape {
    pub fn new(
        base: &BoxShape,
        sphere: &SphereShape,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let unsupported = |message: String| {
            WorkerError::new("UNSUPPORTED_OPERATION", message).feature(feature_id)
        };
        let center = [
            0.5 * (base.min[0] + base.max[0]),
            0.5 * (base.min[1] + base.max[1]),
            0.5 * (base.min[2] + base.max[2]),
        ];
        let half = [
            0.5 * (base.max[0] - base.min[0]),
            0.5 * (base.max[1] - base.min[1]),
            0.5 * (base.max[2] - base.min[2]),
        ];
        let tolerance = 1.0e-7;
        if half.iter().any(|value| *value <= tolerance)
            || half
                .iter()
                .any(|value| (value - half[0]).abs() > tolerance)
        {
            return Err(unsupported(format!(
                "Feature `{feature_id}` sphere intersection requires a cube box by the candidate kernel"
            )));
        }
        if center
            .iter()
            .zip(sphere.center.iter())
            .any(|(a, b)| (a - b).abs() > tolerance)
        {
            return Err(unsupported(format!(
                "Feature `{feature_id}` sphere intersection requires the sphere centre to coincide with the box centre by the candidate kernel"
            )));
        }
        let half_extent = half[0];
        let radius = sphere.radius;
        if !(radius > half_extent + tolerance && radius < half_extent * 2.0_f64.sqrt() - tolerance)
        {
            return Err(unsupported(format!(
                "Feature `{feature_id}` sphere intersection supports radii strictly between the box half extent and its face diagonal by the candidate kernel"
            )));
        }
        Ok(Self {
            center,
            half_extent,
            radius,
            box_feature_id: base.feature_id.clone(),
            sphere_feature_id: sphere.feature_id.clone(),
            feature_id: feature_id.to_owned(),
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn volume(&self) -> f64 {
        let r = self.radius;
        let a = self.half_extent;
        let h = r - a;
        4.0 * PI * r * r * r / 3.0 - 2.0 * PI * h * h * (2.0 * r + a)
    }

    pub fn area(&self) -> f64 {
        let r = self.radius;
        let a = self.half_extent;
        let h = r - a;
        4.0 * PI * r * r - 12.0 * PI * r * h + 6.0 * PI * (r * r - a * a)
    }

    pub fn disk_radius(&self) -> f64 {
        (self.radius * self.radius - self.half_extent * self.half_extent)
            .max(0.0)
            .sqrt()
    }

    pub fn bounds(&self) -> Bounds {
        let a = self.half_extent;
        Bounds::from_min_max(
            [
                self.center[0] - a,
                self.center[1] - a,
                self.center[2] - a,
            ],
            [
                self.center[0] + a,
                self.center[1] + a,
                self.center[2] + a,
            ],
        )
    }

    fn face_normal(face: usize) -> [f64; 3] {
        let axis = face / 2;
        let positive = face % 2 == 1;
        let mut normal = [0.0; 3];
        normal[axis] = if positive { 1.0 } else { -1.0 };
        normal
    }

    fn face_center(&self, face: usize) -> [f64; 3] {
        let mut point = self.center;
        let axis = face / 2;
        point[axis] += if face % 2 == 1 {
            self.half_extent
        } else {
            -self.half_extent
        };
        point
    }

    pub fn mass_properties(&self) -> MassProperties {
        let r = self.radius;
        let a = self.half_extent;
        let volume = self.volume();
        let cap_r2 = 0.5
            * PI
            * (r.powi(4) * (r - a) - (r.powi(5) - a.powi(5)) / 5.0);
        let total_r2 = 4.0 * PI * r.powi(5) / 5.0 - 6.0 * cap_r2;
        let moment = 2.0 * total_r2 / 3.0;
        MassProperties {
            volume,
            area: self.area(),
            centroid: self.center,
            inertia: [[moment, 0.0, 0.0], [0.0, moment, 0.0], [0.0, 0.0, moment]],
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let length = dot(direction, direction).sqrt();
        if length <= 1.0e-15 {
            return self.center;
        }
        let u = scale(direction, 1.0 / length);
        let a = self.half_extent;
        let r = self.radius;
        let mut best_point = [0.0; 3];
        let mut best_value = f64::NEG_INFINITY;
        for mask in 0usize..8 {
            let mut q = [0.0; 3];
            let mut fixed = 0usize;
            let mut free_norm = 0.0;
            for axis in 0..3 {
                if mask & (1 << axis) != 0 {
                    q[axis] = if u[axis] >= 0.0 { a } else { -a };
                    fixed += 1;
                } else {
                    free_norm += u[axis] * u[axis];
                }
            }
            if free_norm > 1.0e-18 {
                let residual = r * r - fixed as f64 * a * a;
                if residual < -1.0e-9 {
                    continue;
                }
                let lambda = (residual.max(0.0) / free_norm).sqrt();
                let mut feasible = true;
                for axis in 0..3 {
                    if mask & (1 << axis) == 0 {
                        q[axis] = lambda * u[axis];
                        if q[axis].abs() > a + 1.0e-9 {
                            feasible = false;
                            break;
                        }
                    }
                }
                if !feasible {
                    continue;
                }
            } else if fixed as f64 * a * a > r * r + 1.0e-9 {
                continue;
            }
            let value = dot(direction, q);
            if value > best_value {
                best_value = value;
                best_point = q;
            }
        }
        add(self.center, best_point)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        if rotation == Mat3::IDENTITY {
            return self.bounds();
        }
        support_rotated_bounds(rotation, |direction| self.support_local(direction))
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "box_sphere_intersection",
            "center": self.center,
            "half_extent": self.half_extent,
            "radius": self.radius,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        7
    }

    pub fn edge_count(&self) -> usize {
        6
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        if index < 6 {
            let radius = self.disk_radius();
            let circle = 2.0 * PI * radius;
            FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * radius * radius,
                perimeter: circle,
                curved_perimeter: circle,
                center: self.face_center(index),
                normal: Some(Self::face_normal(index)),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            }
        } else {
            let r = self.radius;
            let a = self.half_extent;
            let h = r - a;
            let boundary = 6.0 * 2.0 * PI * self.disk_radius();
            FaceInfo {
                surface_type: "SPHERE",
                type_code: SURFACE_SPHERE,
                area: 4.0 * PI * r * r - 12.0 * PI * r * h,
                perimeter: boundary,
                curved_perimeter: boundary,
                center: self.center,
                normal: None,
                radius: Some(r),
                bottom_radius: None,
                top_radius: None,
            }
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let face = index % 6;
        let radius = self.disk_radius();
        EdgeInfo {
            curve_type: "CIRCLE",
            type_code: CURVE_CIRCLE,
            length: 2.0 * PI * radius,
            center: self.face_center(face),
            radius: Some(radius),
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        if index >= 6 {
            return None;
        }
        let axis = match index {
            0 => Axis::NegX,
            1 => Axis::X,
            2 => Axis::NegY,
            3 => Axis::Y,
            4 => Axis::NegZ,
            _ => Axis::Z,
        };
        Some((self.face_center(index), self.disk_radius(), axis))
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 6 {
            disk_bounds(
                self.face_center(index),
                Self::face_normal(index),
                self.disk_radius(),
                rotation,
            )
        } else {
            self.rotated_bounds(rotation)
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let face = index % 6;
        disk_bounds(
            self.face_center(face),
            Self::face_normal(face),
            self.disk_radius(),
            rotation,
        )
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = Vec::new();
        let names = ["x_min", "x_max", "y_min", "y_max", "bottom", "top"];
        for (index, role) in names.iter().enumerate() {
            roles.push((format!("{}/{role}", self.box_feature_id), index));
            if matches!(*role, "top" | "bottom") {
                roles.push(((*role).to_owned(), index));
            }
        }
        roles.push((format!("{}/surface", self.sphere_feature_id), 6));
        roles
    }
}

fn support_rotated_bounds(
    rotation: Mat3,
    support: impl Fn([f64; 3]) -> [f64; 3],
) -> Bounds {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for axis in 0..3 {
        let direction = [
            rotation.0[axis][0],
            rotation.0[axis][1],
            rotation.0[axis][2],
        ];
        let positive = support(direction);
        let negative = support(scale(direction, -1.0));
        max[axis] = dot(direction, positive);
        min[axis] = dot(direction, negative);
    }
    Bounds::from_min_max(min, max)
}

#[derive(Clone, Debug)]
pub struct PerpendicularCylindersShape {
    pub center: [f64; 3],
    pub axis_u: usize,
    pub axis_v: usize,
    pub axis_w: usize,
    pub radius_u: f64,
    pub radius_v: f64,
    pub first_feature_id: String,
    pub second_feature_id: String,
    pub feature_id: String,
}

fn unit_axis(axis: usize) -> [f64; 3] {
    let mut vector = [0.0; 3];
    vector[axis] = 1.0;
    vector
}

impl PerpendicularCylindersShape {
    pub fn new(
        first: &CylinderShape,
        second: &CylinderShape,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let unsupported = |message: String| {
            WorkerError::new("UNSUPPORTED_OPERATION", message).feature(feature_id)
        };
        let first_axis = first.axis.index();
        let second_axis = second.axis.index();
        if first_axis == second_axis {
            return Err(unsupported(format!(
                "Feature `{feature_id}` cylinder intersection requires perpendicular axes by the candidate kernel"
            )));
        }
        let remaining = 3 - first_axis - second_axis;
        let crossing_tolerance = 1.0e-7;
        if (first.base[remaining] - second.base[remaining]).abs() > crossing_tolerance {
            return Err(unsupported(format!(
                "Feature `{feature_id}` cylinder intersection requires the two cylinder axes to cross by the candidate kernel"
            )));
        }
        let mut center = [0.0; 3];
        center[first_axis] = second.base[first_axis];
        center[second_axis] = first.base[second_axis];
        center[remaining] = first.base[remaining];

        let mut radius_u = first.radius;
        let mut radius_v = second.radius;
        let mut axis_u = first_axis;
        let mut axis_v = second_axis;
        if radius_u > radius_v {
            std::mem::swap(&mut radius_u, &mut radius_v);
            std::mem::swap(&mut axis_u, &mut axis_v);
        }
        let axis_w = 3 - axis_u - axis_v;

        let first_dir = first.axis.direction()[first_axis];
        let first_low = first.base[first_axis].min(first.base[first_axis] + first_dir * first.height);
        let first_high = first.base[first_axis].max(first.base[first_axis] + first_dir * first.height);
        let second_dir = second.axis.direction()[second_axis];
        let second_low = second.base[second_axis].min(second.base[second_axis] + second_dir * second.height);
        let second_high = second.base[second_axis].max(second.base[second_axis] + second_dir * second.height);
        let requirement_u = radius_v;
        let requirement_v = radius_u;
        if center[first_axis] - requirement_u < first_low - crossing_tolerance
            || center[first_axis] + requirement_u > first_high + crossing_tolerance
            || center[second_axis] - requirement_v < second_low - crossing_tolerance
            || center[second_axis] + requirement_v > second_high + crossing_tolerance
        {
            return Err(unsupported(format!(
                "Feature `{feature_id}` cylinder intersection requires both finite cylinders to cover the common solid by the candidate kernel"
            )));
        }
        Ok(Self {
            center,
            axis_u,
            axis_v,
            axis_w,
            radius_u,
            radius_v,
            first_feature_id: first.feature_id.clone(),
            second_feature_id: second.feature_id.clone(),
            feature_id: feature_id.to_owned(),
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn point(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        let eu = unit_axis(self.axis_u);
        let ev = unit_axis(self.axis_v);
        let ew = unit_axis(self.axis_w);
        add(
            self.center,
            add(scale(eu, u), add(scale(ev, v), scale(ew, w))),
        )
    }

    fn simpson(integrand: impl Fn(f64) -> f64) -> f64 {
        const N: usize = 8192;
        let a = 0.0;
        let b = PI / 2.0;
        let h = (b - a) / N as f64;
        let mut sum = integrand(a) + integrand(b);
        for index in 1..N {
            let x = a + index as f64 * h;
            sum += if index % 2 == 0 { 2.0 } else { 4.0 } * integrand(x);
        }
        sum * h / 3.0
    }

    pub fn volume(&self) -> f64 {
        let m = self.radius_u;
        let big = self.radius_v;
        if (m - big).abs() <= 1.0e-12 {
            return 16.0 * m * m * m / 3.0;
        }
        let m2 = m * m;
        let big2 = big * big;
        Self::simpson(|theta| {
            let (sin, cos) = theta.sin_cos();
            8.0 * m2 * cos * cos * (big2 - m2 * sin * sin).sqrt()
        })
    }

    pub fn area(&self) -> f64 {
        let m = self.radius_u;
        let big = self.radius_v;
        if (m - big).abs() <= 1.0e-12 {
            return 16.0 * m * m;
        }
        let m2 = m * m;
        let big2 = big * big;
        let area1 = 8.0
            * m
            * Self::simpson(|theta| {
                let (sin, _) = theta.sin_cos();
                (big2 - m2 * sin * sin).sqrt()
            });
        let area2 = 8.0
            * big
            * m2
            * Self::simpson(|theta| {
                let (sin, cos) = theta.sin_cos();
                let denominator = (big2 - m2 * sin * sin).sqrt();
                if denominator <= 1.0e-15 {
                    0.0
                } else {
                    cos * cos / denominator
                }
            });
        area1 + area2
    }

    pub fn mass_properties(&self) -> MassProperties {
        let m = self.radius_u;
        let big = self.radius_v;
        let m2 = m * m;
        let big2 = big * big;
        let volume = self.volume();
        let [_, int_u2, int_v2, int_w2] =
            Self::simpson_tuple(0.0, PI / 2.0, |theta| {
                let (sin, cos) = theta.sin_cos();
                let a = m * cos;
                let b = (big2 - m2 * sin * sin).sqrt();
                let w = m * sin;
                let vol = 8.0 * a * a * b;
                let iu = (8.0 / 3.0) * a * a * b * b * b;
                let iv = (8.0 / 3.0) * b * a * a * a * a;
                let iw = 8.0 * a * a * b * w * w;
                [vol, iu, iv, iw]
            });
        let i_uu = int_v2 + int_w2;
        let i_vv = int_u2 + int_w2;
        let i_ww = int_u2 + int_v2;
        let mut inertia = [[0.0; 3]; 3];
        inertia[self.axis_u][self.axis_u] = i_uu;
        inertia[self.axis_v][self.axis_v] = i_vv;
        inertia[self.axis_w][self.axis_w] = i_ww;
        MassProperties {
            volume,
            area: self.area(),
            centroid: self.center,
            inertia,
        }
    }

    fn simpson_tuple<const N: usize>(
        a: f64,
        b: f64,
        integrand: impl Fn(f64) -> [f64; N],
    ) -> [f64; N] {
        let steps = 8192usize;
        let h = (b - a) / steps as f64;
        let mut sum = integrand(a);
        let end = integrand(b);
        for index in 0..N {
            sum[index] += end[index];
        }
        for step in 1..steps {
            let x = a + step as f64 * h;
            let value = integrand(x);
            let weight = if step % 2 == 0 { 2.0 } else { 4.0 };
            for index in 0..N {
                sum[index] += weight * value[index];
            }
        }
        for index in 0..N {
            sum[index] *= h / 3.0;
        }
        sum
    }

    pub fn bounds(&self) -> Bounds {
        let mut min = self.center;
        let mut max = self.center;
        min[self.axis_u] -= self.radius_v;
        max[self.axis_u] += self.radius_v;
        min[self.axis_v] -= self.radius_u;
        max[self.axis_v] += self.radius_u;
        min[self.axis_w] -= self.radius_u;
        max[self.axis_w] += self.radius_u;
        Bounds::from_min_max(min, max)
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let eu = unit_axis(self.axis_u);
        let ev = unit_axis(self.axis_v);
        let ew = unit_axis(self.axis_w);
        let du = dot(direction, eu);
        let dv = dot(direction, ev);
        let dw = dot(direction, ew);
        let m = self.radius_u;
        let big = self.radius_v;
        let objective = |w: f64| -> f64 {
            let big_term = (big * big - w * w).max(0.0).sqrt();
            let small_term = (m * m - w * w).max(0.0).sqrt();
            du.abs() * big_term + dv.abs() * small_term + dw * w
        };
        let mut low = -m;
        let mut high = m;
        for _ in 0..80 {
            let left = low + (high - low) / 3.0;
            let right = high - (high - low) / 3.0;
            if objective(left) < objective(right) {
                low = left;
            } else {
                high = right;
            }
        }
        let w = 0.5 * (low + high);
        let u_mag = (big * big - w * w).max(0.0).sqrt();
        let v_mag = (m * m - w * w).max(0.0).sqrt();
        let u = if du >= 0.0 { u_mag } else { -u_mag };
        let v = if dv >= 0.0 { v_mag } else { -v_mag };
        self.point(u, v, w)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        if rotation == Mat3::IDENTITY {
            return self.bounds();
        }
        support_rotated_bounds(rotation, |direction| self.support_local(direction))
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "perpendicular_cylinders_intersection",
            "center": self.center,
            "axis_u": self.axis_u,
            "axis_v": self.axis_v,
            "radius_u": self.radius_u,
            "radius_v": self.radius_v,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        3
    }

    pub fn edge_count(&self) -> usize {
        0
    }

    pub fn cylinder_area1(&self) -> f64 {
        let m = self.radius_u;
        let big = self.radius_v;
        if (m - big).abs() <= 1.0e-12 {
            return 8.0 * m * m;
        }
        let m2 = m * m;
        let big2 = big * big;
        8.0 * m
            * Self::simpson(|theta| {
                let (sin, _) = theta.sin_cos();
                (big2 - m2 * sin * sin).sqrt()
            })
    }

    pub fn cylinder_area2(&self) -> f64 {
        let m = self.radius_u;
        let big = self.radius_v;
        if (m - big).abs() <= 1.0e-12 {
            return 8.0 * m * m;
        }
        let m2 = m * m;
        let big2 = big * big;
        8.0 * big
            * m2
            * Self::simpson(|theta| {
                let (sin, cos) = theta.sin_cos();
                let denominator = (big2 - m2 * sin * sin).sqrt();
                if denominator <= 1.0e-15 {
                    0.0
                } else {
                    cos * cos / denominator
                }
            })
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        match index {
            0 => FaceInfo {
                surface_type: "CYLINDER",
                type_code: SURFACE_CYLINDER,
                area: self.cylinder_area1(),
                perimeter: 0.0,
                curved_perimeter: 0.0,
                center: self.center,
                normal: None,
                radius: Some(self.radius_u),
                bottom_radius: None,
                top_radius: None,
            },
            _ => {
                let area = 0.5 * self.cylinder_area2();
                let mut center = self.center;
                center[self.axis_u] += if index == 1 {
                    self.radius_v * 0.5
                } else {
                    -self.radius_v * 0.5
                };
                FaceInfo {
                    surface_type: "CYLINDER",
                    type_code: SURFACE_CYLINDER,
                    area,
                    perimeter: 0.0,
                    curved_perimeter: 0.0,
                    center,
                    normal: None,
                    radius: Some(self.radius_v),
                    bottom_radius: None,
                    top_radius: None,
                }
            }
        }
    }

    pub fn face_rotated_bounds(&self, _index: usize, rotation: Mat3) -> Bounds {
        self.rotated_bounds(rotation)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        vec![
            (format!("{}/side", self.first_feature_id), 0),
            (format!("{}/surface", self.second_feature_id), 1),
            (format!("{}/surface", self.second_feature_id), 2),
        ]
    }
}
