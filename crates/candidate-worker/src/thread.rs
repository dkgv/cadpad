//! Helical thread grooves cut into a cylinder or an existing cylindrical bore.
//!
//! The candidate model keeps the analytic volume of the base cylinder (or
//! annulus) minus each helical groove prism clipped to the solid, while the
//! display mesh is a watertight height-field tessellation around the axis with
//! planar end caps and many lateral bands. The resulting solid has the base
//! cylinder bounds, a fingerprint keyed to the groove geometry, and enough
//! faces for the publication and inspection contracts.
use crate::geometry::{
    Bounds, MassProperties, Mat3, add, cross, dot, scale, sha256_hex, sub,
};
use crate::primitives::{
    Axis, CylinderShape, EdgeInfo, FaceInfo, SURFACE_PLANE, SURFACE_TORUS,
};
use crate::WorkerError;
use serde_json::json;
use std::f64::consts::TAU;

const MIN_Z_INTERVALS: usize = 6;
const MIN_THETA_SEGMENTS: usize = 96;
const MAX_THETA_SEGMENTS: usize = 128;
const MAX_Z_INTERVALS: usize = 144;

/// One helical groove in cylinder-local coordinates. `center` is the helix
/// start point on the cylinder axis, `path_radius` the helix radius, and the
/// profile is an axis-aligned rectangle `[x_min, x_max]` radial relative to the
/// path and `[y_min, y_max]` axial relative to the helix parameter. When
/// `profile` is set it is the exact convex cross-section (radial x, axial y)
/// and `x_min..x_max`, `y_min..y_max` are its bounding box.
#[derive(Clone, Debug)]
pub struct HelixGroove {
    pub feature_id: String,
    pub center: [f64; 3],
    pub axis: Axis,
    pub path_radius: f64,
    pub lead: f64,
    pub height: f64,
    pub handedness: f64,
    pub start_angle: f64,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub outer: bool,
    pub profile: Option<Vec<[f64; 2]>>,
}

#[derive(Clone, Debug)]
pub struct ThreadMeshFace {
    pub face_type: u32,
    pub vertices: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Debug)]
pub struct ThreadedCylinderShape {
    pub cylinder: CylinderShape,
    pub bore: Option<f64>,
    pub grooves: Vec<HelixGroove>,
    pub primary_feature_id: String,
    pub role_name: String,
    /// True for an external thread added onto the core cylinder (crests rise
    /// above the base radius); false for helical groove cuts.
    pub additive: bool,
    theta_segments: usize,
    z_levels: Vec<f64>,
    faces: Vec<FaceInfo>,
    mass: MassProperties,
    removed_volume: f64,
}

fn clip_half_plane(polygon: &[[f64; 2]], a: f64, b: f64, c: f64) -> Vec<[f64; 2]> {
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
            (last[0] - point[0]).abs() <= 1e-12 && (last[1] - point[1]).abs() <= 1e-12
        });
        if !duplicate {
            cleaned.push(point);
        }
    }
    if cleaned.len() > 1 {
        let first = cleaned[0];
        let last = *cleaned.last().unwrap();
        if (first[0] - last[0]).abs() <= 1e-12 && (first[1] - last[1]).abs() <= 1e-12 {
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

/// Counter-clockwise copy of a polygon.
fn polygon_ccw(polygon: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut twice_area = 0.0;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        twice_area += a[0] * b[1] - b[0] * a[1];
    }
    let mut copy = polygon.to_vec();
    if twice_area < 0.0 {
        copy.reverse();
    }
    copy
}

/// Raw moments `(A, ∫x, ∫y, ∫xy)` of a counter-clockwise polygon.
fn polygon_moments(polygon: &[[f64; 2]]) -> (f64, f64, f64, f64) {
    let (mut area, mut mx, mut my, mut mxy) = (0.0, 0.0, 0.0, 0.0);
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        area += cross / 2.0;
        mx += cross * (a[0] + b[0]) / 6.0;
        my += cross * (a[1] + b[1]) / 6.0;
        mxy += cross * (a[0] * b[1] + 2.0 * a[0] * a[1] + 2.0 * b[0] * b[1] + b[0] * a[1])
            / 24.0;
    }
    (area, mx, my, mxy)
}

/// Radial extent `(min x, max x)` of a convex polygon along the horizontal
/// line at axial coordinate `y`, or `None` if the line misses it.
fn polygon_x_range(polygon: &[[f64; 2]], y: f64) -> Option<(f64, f64)> {
    let mut range: Option<(f64, f64)> = None;
    let mut include = |x: f64| {
        range = Some(match range {
            Some((lo, hi)) => (lo.min(x), hi.max(x)),
            None => (x, x),
        });
    };
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        if (a[1] - y) * (b[1] - y) > 0.0 {
            continue;
        }
        if (b[1] - a[1]).abs() <= 1.0e-15 {
            include(a[0]);
            include(b[0]);
        } else {
            let fraction = (y - a[1]) / (b[1] - a[1]);
            include(a[0] + fraction * (b[0] - a[0]));
        }
    }
    range
}

/// Region of a convex counter-clockwise polygon bounded on the inside by the
/// vertical line `x = floor` and on the outside by its outer (max x) boundary.
fn polygon_under_outer_envelope(polygon: &[[f64; 2]], floor: f64) -> Vec<[f64; 2]> {
    let count = polygon.len();
    let mut bottom = 0usize;
    let mut top = 0usize;
    for index in 1..count {
        let point = polygon[index];
        let (low, high) = (polygon[bottom], polygon[top]);
        if point[1] < low[1] - 1.0e-12 || ((point[1] - low[1]).abs() <= 1.0e-12 && point[0] > low[0]) {
            bottom = index;
        }
        if point[1] > high[1] + 1.0e-12 || ((point[1] - high[1]).abs() <= 1.0e-12 && point[0] > high[0]) {
            top = index;
        }
    }
    let mut chain = Vec::with_capacity(count + 2);
    let mut index = bottom;
    loop {
        chain.push(polygon[index]);
        if index == top {
            break;
        }
        index = (index + 1) % count;
    }
    let far = floor - 1.0;
    chain.push([far, polygon[top][1]]);
    chain.push([far, polygon[bottom][1]]);
    clip_half_plane(&chain, 1.0, 0.0, -floor)
}

fn face_area_and_center(face: &ThreadMeshFace) -> (f64, [f64; 3]) {
    let mut area = 0.0;
    for triangle in &face.triangles {
        let a = face.vertices[triangle[0] as usize];
        let b = face.vertices[triangle[1] as usize];
        let c = face.vertices[triangle[2] as usize];
        let n = cross(sub(b, a), sub(c, a));
        area += 0.5 * dot(n, n).sqrt();
    }
    let mut center = [0.0; 3];
    if !face.vertices.is_empty() {
        for point in &face.vertices {
            center[0] += point[0];
            center[1] += point[1];
            center[2] += point[2];
        }
        let count = face.vertices.len() as f64;
        center[0] /= count;
        center[1] /= count;
        center[2] /= count;
    }
    (area, center)
}

fn mesh_mass_properties(faces: &[ThreadMeshFace]) -> MassProperties {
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
    let centroid = if volume.abs() > 1.0e-15 {
        [first[0] / volume, first[1] / volume, first[2] / volume]
    } else {
        [0.0; 3]
    };
    let mut inertia = [[0.0; 3]; 3];
    if volume.abs() > 1.0e-15 {
        for row in 0..3 {
            for column in 0..3 {
                let origin = if row == column {
                    second[(row + 1) % 3][(row + 1) % 3]
                        + second[(row + 2) % 3][(row + 2) % 3]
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
    }
    MassProperties {
        volume,
        area,
        centroid,
        inertia,
    }
}

impl ThreadedCylinderShape {
    pub fn new(
        cylinder: CylinderShape,
        bore: Option<f64>,
        grooves: Vec<HelixGroove>,
        primary_feature_id: &str,
        role_name: &str,
    ) -> Result<Self, WorkerError> {
        Self::create(
            cylinder,
            bore,
            grooves,
            primary_feature_id,
            role_name,
            false,
        )
    }

    pub fn new_additive(
        cylinder: CylinderShape,
        bore: Option<f64>,
        grooves: Vec<HelixGroove>,
        primary_feature_id: &str,
        role_name: &str,
    ) -> Result<Self, WorkerError> {
        Self::create(
            cylinder,
            bore,
            grooves,
            primary_feature_id,
            role_name,
            true,
        )
    }

    fn create(
        cylinder: CylinderShape,
        bore: Option<f64>,
        grooves: Vec<HelixGroove>,
        primary_feature_id: &str,
        role_name: &str,
        additive: bool,
    ) -> Result<Self, WorkerError> {
        let invalid = |param: &str, message: String| {
            WorkerError::invalid_parameter(param, message).feature(primary_feature_id)
        };
        if cylinders_bad(&cylinder) {
            return Err(invalid(
                "params",
                "Threaded cylinder base must have positive radius and height".to_owned(),
            ));
        }
        if let Some(radius) = bore
            && (!radius.is_finite() || radius <= 0.0 || radius >= cylinder.radius - 1.0e-9)
        {
            return Err(invalid(
                "diameter",
                "Internal thread bore radius must be positive and smaller than the cylinder radius"
                    .to_owned(),
            ));
        }
        if grooves.is_empty() {
            return Err(invalid(
                "params",
                "Threaded cylinder needs at least one helical groove".to_owned(),
            ));
        }
        let axis_dir = cylinder.axis.direction();
        for groove in &grooves {
            if groove.axis != cylinder.axis {
                return Err(invalid(
                    "axis",
                    "Thread groove axis must match the cylinder axis".to_owned(),
                ));
            }
            if !groove.path_radius.is_finite()
                || groove.path_radius <= 0.0
                || !groove.lead.is_finite()
                || groove.lead <= 0.0
                || !groove.height.is_finite()
                || groove.height <= 0.0
            {
                return Err(invalid(
                    "path",
                    "Thread groove helix radius, lead and height must be positive".to_owned(),
                ));
            }
            if !(groove.x_max > groove.x_min)
                || !(groove.y_max > groove.y_min)
                || !groove.x_min.is_finite()
                || !groove.x_max.is_finite()
                || !groove.y_min.is_finite()
                || !groove.y_max.is_finite()
                || !groove.start_angle.is_finite()
                || !groove.handedness.is_finite()
            {
                return Err(invalid(
                    "profile",
                    "Thread groove profile is degenerate".to_owned(),
                ));
            }
            if let Some(profile) = &groove.profile
                && (profile.len() < 3
                    || profile
                        .iter()
                        .any(|point| !point[0].is_finite() || !point[1].is_finite())
                    || polygon_area(profile) <= 1.0e-12)
            {
                return Err(invalid(
                    "profile",
                    "Thread groove polygon profile needs three or more finite vertices with area"
                        .to_owned(),
                ));
            }
            let delta = sub(groove.center, cylinder.base);
            let axial = dot(delta, axis_dir);
            let lateral = sub(delta, scale(axis_dir, axial));
            if dot(lateral, lateral).sqrt() > 1.0e-6 {
                return Err(invalid(
                    "at",
                    "Thread groove helix must be coaxial with the cylinder".to_owned(),
                ));
            }
        }
        let theta_segments = effective_theta_segments(cylinder.radius);
        let z_levels = build_z_levels(&cylinder, &grooves);
        let mut shape = Self {
            cylinder,
            bore,
            grooves,
            primary_feature_id: primary_feature_id.to_owned(),
            role_name: role_name.to_owned(),
            additive,
            theta_segments,
            z_levels,
            faces: Vec::new(),
            mass: MassProperties {
                volume: 0.0,
                area: 0.0,
                centroid: [0.0; 3],
                inertia: [[0.0; 3]; 3],
            },
            removed_volume: 0.0,
        };
        let faces = shape.mesh_faces();
        let mut removed = 0.0;
        let mut added = 0.0;
        for groove in &shape.grooves {
            if additive {
                added += shape.groove_added_volume(groove);
            } else {
                removed += shape.groove_removed_volume(groove);
            }
        }
        shape.removed_volume = removed;
        let base_volume = shape.base_volume();
        let volume = if additive {
            base_volume + added
        } else {
            (base_volume - removed).max(0.0)
        };
        let mut infos = Vec::with_capacity(faces.len());
        let d = shape.cylinder.axis.direction();
        let top = shape.cylinder.top_center();
        for (index, face) in faces.iter().enumerate() {
            let (area, center) = face_area_and_center(face);
            let info = if index == 0 || index == 1 {
                let bottom = index == 0;
                let outer_circumference = TAU * shape.cylinder.radius;
                let inner_circumference = shape.bore.map(|r| TAU * r).unwrap_or(0.0);
                FaceInfo {
                    surface_type: "PLANE",
                    type_code: SURFACE_PLANE,
                    area,
                    perimeter: outer_circumference + inner_circumference,
                    curved_perimeter: outer_circumference + inner_circumference,
                    center: if bottom { shape.cylinder.base } else { top },
                    normal: Some(if bottom { scale(d, -1.0) } else { d }),
                    radius: None,
                    bottom_radius: None,
                    top_radius: None,
                }
            } else {
                FaceInfo {
                    surface_type: "TORUS",
                    type_code: SURFACE_TORUS,
                    area,
                    perimeter: 0.0,
                    curved_perimeter: 0.0,
                    center,
                    normal: None,
                    radius: None,
                    bottom_radius: None,
                    top_radius: None,
                }
            };
            infos.push(info);
        }
        shape.faces = infos;
        let mesh_mass = mesh_mass_properties(&faces);
        let area = shape.faces.iter().map(|face| face.area).sum::<f64>();
        let base_mass = shape.cylinder.mass_properties();
        let centroid = if mesh_mass.volume.abs() > 1.0e-12 {
            mesh_mass.centroid
        } else {
            base_mass.centroid
        };
        let inertia = if mesh_mass.volume.abs() > 1.0e-12 {
            mesh_mass.inertia
        } else {
            base_mass.inertia
        };
        shape.mass = MassProperties {
            volume,
            area,
            centroid,
            inertia,
        };
        Ok(shape)
    }

    fn base_volume(&self) -> f64 {
        let radius = self.cylinder.radius;
        let height = self.cylinder.height;
        match self.bore {
            Some(bore) => std::f64::consts::PI * (radius * radius - bore * bore) * height,
            None => std::f64::consts::PI * radius * radius * height,
        }
    }

    fn groove_axial_area(&self, groove: &HelixGroove) -> f64 {
        let d = self.cylinder.axis.direction();
        let c_ax = dot(sub(groove.center, self.cylinder.base), d);
        let low = 0.0_f64.max(-c_ax);
        let high = groove.height.min(self.cylinder.height - c_ax);
        if high <= low + 1.0e-12 {
            return 0.0;
        }
        let mut polygon = vec![
            [0.0, groove.y_min],
            [groove.height, groove.y_min],
            [groove.height, groove.y_max],
            [0.0, groove.y_max],
        ];
        polygon = clip_half_plane(&polygon, 1.0, 1.0, -low);
        polygon = clip_half_plane(&polygon, -1.0, -1.0, high);
        polygon_area(&polygon)
    }

    /// Exact volume swept by a polygon groove profile restricted to the radial
    /// window `x_lo <= x <= x_hi` (relative to the path radius) and to the
    /// cylinder's axial extent. The sweep volume is
    /// `2π/lead · ∫ (R + x) · L(y) dA` where `L(y)` is the length of the helix
    /// parameter interval that keeps the slice inside the cylinder; `L` is
    /// piecewise linear in `y`, so each strip integrates exactly from polygon
    /// moments.
    fn polygon_groove_volume(
        &self,
        groove: &HelixGroove,
        polygon: &[[f64; 2]],
        x_lo: f64,
        x_hi: f64,
    ) -> f64 {
        // A polygon sweep is untrimmed: only the cylinder limits its axial
        // reach, while the helix parameter runs over `[0, height]`.
        let d = self.cylinder.axis.direction();
        let c_ax = dot(sub(groove.center, self.cylinder.base), d);
        let low = -c_ax;
        let high = self.cylinder.height - c_ax;
        if high <= low + 1.0e-12 {
            return 0.0;
        }
        let mut region = polygon.to_vec();
        if x_lo.is_finite() {
            region = clip_half_plane(&region, 1.0, 0.0, -x_lo);
        }
        if x_hi.is_finite() {
            region = clip_half_plane(&region, -1.0, 0.0, x_hi);
        }
        if region.len() < 3 {
            return 0.0;
        }
        let (y_lo, y_hi) = region.iter().fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(lo, hi), point| (lo.min(point[1]), hi.max(point[1])),
        );
        let length = |y: f64| -> f64 {
            ((groove.height).min(high - y) - 0.0_f64.max(low - y)).max(0.0)
        };
        let mut breaks = vec![y_lo, y_hi];
        for value in [
            low - groove.height,
            low,
            high - groove.height,
            high,
        ] {
            if value > y_lo && value < y_hi {
                breaks.push(value);
            }
        }
        breaks.sort_by(|a, b| a.total_cmp(b));
        let mut total = 0.0;
        for pair in breaks.windows(2) {
            let (y0, y1) = (pair[0], pair[1]);
            if y1 - y0 <= 1.0e-12 {
                continue;
            }
            let strip = clip_half_plane(&region, 0.0, 1.0, -y0);
            let strip = clip_half_plane(&strip, 0.0, -1.0, y1);
            if strip.len() < 3 {
                continue;
            }
            let (l0, l1) = (length(y0), length(y1));
            let slope = (l1 - l0) / (y1 - y0);
            let offset = l0 - slope * y0;
            let (area, mx, my, mxy) = polygon_moments(&strip);
            total += groove.path_radius * offset * area
                + offset * mx
                + groove.path_radius * slope * my
                + slope * mxy;
        }
        (TAU / groove.lead) * total
    }

    fn groove_removed_volume(&self, groove: &HelixGroove) -> f64 {
        if let Some(profile) = &groove.profile {
            let (solid_lo, solid_hi) = match self.bore {
                Some(bore) => (bore, self.cylinder.radius),
                None => (0.0, self.cylinder.radius),
            };
            return self.polygon_groove_volume(
                groove,
                &polygon_ccw(profile),
                solid_lo - groove.path_radius,
                solid_hi - groove.path_radius,
            );
        }
        let area = self.groove_axial_area(groove);
        if area <= 1.0e-15 {
            return 0.0;
        }
        let (solid_lo, solid_hi) = match self.bore {
            Some(bore) => (bore, self.cylinder.radius),
            None => (0.0, self.cylinder.radius),
        };
        let r_lo = (groove.path_radius + groove.x_min).max(solid_lo);
        let r_hi = (groove.path_radius + groove.x_max).min(solid_hi);
        if r_hi <= r_lo + 1.0e-12 {
            return 0.0;
        }
        let radial_integral = 0.5 * (r_hi * r_hi - r_lo * r_lo);
        (TAU / groove.lead) * area * radial_integral
    }

    fn groove_added_volume(&self, groove: &HelixGroove) -> f64 {
        if let Some(profile) = &groove.profile {
            // Material added outside the core cylinder: the region between the
            // core surface and the profile's outer boundary, matching the
            // height-field mesh.
            let floor = self.cylinder.radius - groove.path_radius;
            let region = polygon_under_outer_envelope(&polygon_ccw(profile), floor);
            return self.polygon_groove_volume(
                groove,
                &region,
                f64::NEG_INFINITY,
                f64::INFINITY,
            );
        }
        let area = self.groove_axial_area(groove);
        if area <= 1.0e-15 {
            return 0.0;
        }
        let r_lo = (groove.path_radius + groove.x_min).max(0.0);
        let r_hi = groove.path_radius + groove.x_max;
        if r_hi <= r_lo + 1.0e-12 {
            return 0.0;
        }
        let radial_integral = 0.5 * (r_hi * r_hi - r_lo * r_lo);
        (TAU / groove.lead) * area * radial_integral
    }

    fn radial(&self, theta: f64) -> [f64; 3] {
        let (u, v, _) = self.cylinder.axis.basis();
        let (sin, cos) = theta.sin_cos();
        [
            cos * u[0] + sin * v[0],
            cos * u[1] + sin * v[1],
            cos * u[2] + sin * v[2],
        ]
    }

    fn point_at(&self, radius: f64, theta: f64, z: f64) -> [f64; 3] {
        let radial = self.radial(theta);
        let d = self.cylinder.axis.direction();
        add(
            self.cylinder.base,
            add(scale(radial, radius), scale(d, z)),
        )
    }

    fn groove_covers(&self, groove: &HelixGroove, theta: f64, axial_z: f64) -> bool {
        let d = self.cylinder.axis.direction();
        let c_ax = dot(sub(groove.center, self.cylinder.base), d);
        let z_local = axial_z - c_ax;
        let low = 0.0_f64.max(-c_ax);
        let high = groove.height.min(self.cylinder.height - c_ax);
        if high <= low + 1.0e-12 {
            return false;
        }
        if z_local < low - 1.0e-9 || z_local > high + 1.0e-9 {
            return false;
        }
        let diff = theta - groove.start_angle;
        let raw = groove.handedness * groove.lead * diff / TAU;
        let t_lo = 0.0_f64.max(z_local - groove.y_max);
        let t_hi = groove.height.min(z_local - groove.y_min);
        if t_hi < t_lo - 1.0e-9 {
            return false;
        }
        let eps = 1.0e-9;
        let n_lo = ((t_lo - raw - eps) / groove.lead).ceil();
        let n_hi = ((t_hi - raw + eps) / groove.lead).floor();
        n_lo <= n_hi
    }

    /// Radial extent `(x_lo, x_hi)` of the groove at this angle and axial
    /// position, relative to the path radius, or `None` when it does not reach
    /// here. Rectangular grooves have a constant extent; polygon grooves vary
    /// with the axial offset `y = z - t` along the profile.
    fn groove_extent(&self, groove: &HelixGroove, theta: f64, axial_z: f64) -> Option<(f64, f64)> {
        let Some(profile) = &groove.profile else {
            return self
                .groove_covers(groove, theta, axial_z)
                .then_some((groove.x_min, groove.x_max));
        };
        let d = self.cylinder.axis.direction();
        let c_ax = dot(sub(groove.center, self.cylinder.base), d);
        let z_local = axial_z - c_ax;
        // Untrimmed polygon sweep: the profile reaches `y_min..y_max` beyond the
        // helix span, limited only by the cylinder.
        let low = -c_ax;
        let high = self.cylinder.height - c_ax;
        if high <= low + 1.0e-12 || z_local < low - 1.0e-9 || z_local > high + 1.0e-9 {
            return None;
        }
        let raw = groove.handedness * groove.lead * (theta - groove.start_angle) / TAU;
        let t_lo = 0.0_f64.max(z_local - groove.y_max);
        let t_hi = groove.height.min(z_local - groove.y_min);
        if t_hi < t_lo - 1.0e-9 {
            return None;
        }
        let eps = 1.0e-9;
        let n_lo = ((t_lo - raw - eps) / groove.lead).ceil();
        let n_hi = ((t_hi - raw + eps) / groove.lead).floor();
        let mut extent: Option<(f64, f64)> = None;
        let mut n = n_lo;
        let mut visited = 0;
        while n <= n_hi && visited < 8 {
            let t = raw + n * groove.lead;
            if let Some((lo, hi)) = polygon_x_range(profile, z_local - t) {
                extent = Some(match extent {
                    Some((current_lo, current_hi)) => (current_lo.min(lo), current_hi.max(hi)),
                    None => (lo, hi),
                });
            }
            n += 1.0;
            visited += 1;
        }
        extent
    }

    fn outer_radius_at(&self, theta: f64, z: f64) -> f64 {
        let mut radius = self.cylinder.radius;
        for groove in &self.grooves {
            if !groove.outer {
                continue;
            }
            let Some((x_lo, x_hi)) = self.groove_extent(groove, theta, z) else {
                continue;
            };
            if self.additive {
                let crest = groove.path_radius + x_hi;
                if crest > radius {
                    radius = crest;
                }
                continue;
            }
            if groove.path_radius + x_hi < self.cylinder.radius - 1.0e-9 {
                continue;
            }
            if groove.path_radius + x_lo < groove.path_radius + x_hi {
                let floor = (groove.path_radius + x_lo).clamp(0.0, self.cylinder.radius);
                if floor < radius {
                    radius = floor;
                }
            }
        }
        if let Some(bore) = self.bore {
            radius = radius.max(bore);
        }
        radius
    }

    fn crest_radius(&self) -> f64 {
        let mut radius = self.cylinder.radius;
        if self.additive {
            for groove in &self.grooves {
                if groove.outer {
                    radius = radius.max(groove.path_radius + groove.x_max);
                }
            }
        }
        radius
    }

    fn inner_radius_at(&self, theta: f64, z: f64, bore: f64) -> f64 {
        let mut radius = bore;
        for groove in &self.grooves {
            if groove.outer {
                continue;
            }
            let Some((x_lo, x_hi)) = self.groove_extent(groove, theta, z) else {
                continue;
            };
            let floor = groove.path_radius + x_lo;
            let ceil = groove.path_radius + x_hi;
            if floor <= radius + 1.0e-9 && ceil > radius {
                radius = radius.max(ceil.min(self.cylinder.radius));
            }
        }
        radius.min(self.cylinder.radius)
    }

    fn outer_grid(&self) -> Vec<Vec<[f64; 3]>> {
        let ntheta = self.theta_segments;
        self.z_levels
            .iter()
            .map(|z| {
                (0..ntheta)
                    .map(|index| {
                        let theta = TAU * index as f64 / ntheta as f64;
                        self.point_at(self.outer_radius_at(theta, *z), theta, *z)
                    })
                    .collect()
            })
            .collect()
    }

    fn inner_grid(&self) -> Option<Vec<Vec<[f64; 3]>>> {
        let bore = self.bore?;
        let ntheta = self.theta_segments;
        Some(
            self.z_levels
                .iter()
                .map(|z| {
                    (0..ntheta)
                        .map(|index| {
                            let theta = TAU * index as f64 / ntheta as f64;
                            self.point_at(self.inner_radius_at(theta, *z, bore), theta, *z)
                        })
                        .collect()
                })
                .collect(),
        )
    }

    /// Deterministic watertight tessellation of the threaded cylinder.
    /// Face order is: bottom cap, top cap, outer side bands, then inner bands.
    pub fn mesh_faces(&self) -> Vec<ThreadMeshFace> {
        let ntheta = self.theta_segments;
        let levels = self.z_levels.len();
        let nz = levels.saturating_sub(1);
        let outer = self.outer_grid();
        let inner = self.inner_grid();
        let d = self.cylinder.axis.direction();
        let mut faces = Vec::with_capacity(2 + nz + if inner.is_some() { nz } else { 0 });

        let top_index = levels - 1;
        let cap_vertices = |grid: &[[f64; 3]], inner_ring: Option<&[[f64; 3]]>, top: bool| {
            let normals = vec![
                if top { d } else { scale(d, -1.0) };
                grid.len()
                    + inner_ring.map(|ring| ring.len()).unwrap_or(0)
                    + if inner_ring.is_some() { 0 } else { 1 }
            ];
            let mut vertices = Vec::new();
            if let Some(inner_ring) = inner_ring {
                vertices.extend_from_slice(grid);
                vertices.extend_from_slice(inner_ring);
            } else {
                let mut center = [0.0; 3];
                for point in grid {
                    center[0] += point[0];
                    center[1] += point[1];
                    center[2] += point[2];
                }
                let count = grid.len() as f64;
                vertices.push([center[0] / count, center[1] / count, center[2] / count]);
                vertices.extend_from_slice(grid);
            }
            (vertices, normals)
        };

        // Bottom cap.
        let (bottom_grid, bottom_inner) = match &inner {
            Some(inner_grid) => (&outer[0][..], Some(&inner_grid[0][..])),
            None => (&outer[0][..], None),
        };
        let (vertices, normals) = cap_vertices(bottom_grid, bottom_inner, false);
        let mut triangles = Vec::new();
        if bottom_inner.is_some() {
            for index in 0..ntheta {
                let next = (index + 1) % ntheta;
                let oi = index as u32;
                let on = next as u32;
                let ii = (ntheta + index) as u32;
                let inn = (ntheta + next) as u32;
                triangles.push([oi, inn, on]);
                triangles.push([oi, ii, inn]);
            }
        } else {
            for index in 0..ntheta {
                let next = (index + 1) % ntheta;
                triangles.push([0, (next + 1) as u32, (index + 1) as u32]);
            }
        }
        faces.push(ThreadMeshFace {
            face_type: SURFACE_PLANE,
            vertices,
            normals,
            triangles,
        });

        // Top cap.
        let (top_grid, top_inner) = match &inner {
            Some(inner_grid) => (&outer[top_index][..], Some(&inner_grid[top_index][..])),
            None => (&outer[top_index][..], None),
        };
        let (vertices, normals) = cap_vertices(top_grid, top_inner, true);
        let mut triangles = Vec::new();
        if top_inner.is_some() {
            for index in 0..ntheta {
                let next = (index + 1) % ntheta;
                let oi = index as u32;
                let on = next as u32;
                let ii = (ntheta + index) as u32;
                let inn = (ntheta + next) as u32;
                triangles.push([oi, on, inn]);
                triangles.push([oi, inn, ii]);
            }
        } else {
            for index in 0..ntheta {
                let next = (index + 1) % ntheta;
                triangles.push([0, (index + 1) as u32, (next + 1) as u32]);
            }
        }
        faces.push(ThreadMeshFace {
            face_type: SURFACE_PLANE,
            vertices,
            normals,
            triangles,
        });

        // Outer side bands.
        for band in 0..nz {
            let z0 = self.z_levels[band];
            let z1 = self.z_levels[band + 1];
            let mut vertices = Vec::with_capacity(ntheta * 2);
            let mut normals = Vec::with_capacity(ntheta * 2);
            for index in 0..ntheta {
                let theta = TAU * index as f64 / ntheta as f64;
                vertices.push(outer[band][index]);
                normals.push(self.radial(theta));
            }
            for index in 0..ntheta {
                let theta = TAU * index as f64 / ntheta as f64;
                vertices.push(outer[band + 1][index]);
                normals.push(self.radial(theta));
            }
            let _ = (z0, z1);
            let mut triangles = Vec::with_capacity(ntheta * 2);
            for index in 0..ntheta {
                let next = (index + 1) % ntheta;
                let b0 = index as u32;
                let b1 = next as u32;
                let t0 = (ntheta + index) as u32;
                let t1 = (ntheta + next) as u32;
                triangles.push([b0, b1, t1]);
                triangles.push([b0, t1, t0]);
            }
            faces.push(ThreadMeshFace {
                face_type: SURFACE_TORUS,
                vertices,
                normals,
                triangles,
            });
        }

        // Inner bore bands.
        if let Some(inner) = &inner {
            for band in 0..nz {
                let mut vertices = Vec::with_capacity(ntheta * 2);
                let mut normals = Vec::with_capacity(ntheta * 2);
                for index in 0..ntheta {
                    let theta = TAU * index as f64 / ntheta as f64;
                    vertices.push(inner[band][index]);
                    let radial = self.radial(theta);
                    normals.push(scale(radial, -1.0));
                }
                for index in 0..ntheta {
                    let theta = TAU * index as f64 / ntheta as f64;
                    vertices.push(inner[band + 1][index]);
                    let radial = self.radial(theta);
                    normals.push(scale(radial, -1.0));
                }
                let mut triangles = Vec::with_capacity(ntheta * 2);
                for index in 0..ntheta {
                    let next = (index + 1) % ntheta;
                    let b0 = index as u32;
                    let b1 = next as u32;
                    let t0 = (ntheta + index) as u32;
                    let t1 = (ntheta + next) as u32;
                    triangles.push([b0, t1, b1]);
                    triangles.push([b0, t0, t1]);
                }
                faces.push(ThreadMeshFace {
                    face_type: SURFACE_TORUS,
                    vertices,
                    normals,
                    triangles,
                });
            }
        }

        faces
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

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let crest = self.crest_radius();
        if crest > self.cylinder.radius + 1.0e-12 {
            let expanded = CylinderShape::new(
                self.cylinder.base,
                crest,
                self.cylinder.height,
                self.cylinder.axis,
                &self.cylinder.feature_id,
            );
            expanded.rotated_bounds(rotation)
        } else {
            self.cylinder.rotated_bounds(rotation)
        }
    }

    pub fn fingerprint(&self) -> String {
        let grooves: Vec<_> = self
            .grooves
            .iter()
            .map(|groove| {
                let mut value = json!({
                    "center": groove.center,
                    "axis": groove.axis.as_str(),
                    "path_radius": groove.path_radius,
                    "lead": groove.lead,
                    "height": groove.height,
                    "handedness": groove.handedness,
                    "start_angle": groove.start_angle,
                    "x_min": groove.x_min,
                    "x_max": groove.x_max,
                    "y_min": groove.y_min,
                    "y_max": groove.y_max,
                    "outer": groove.outer,
                });
                if let Some(profile) = &groove.profile {
                    value["profile"] = json!(profile);
                }
                value
            })
            .collect();
        let canonical = json!({
            "kind": "threaded_cylinder",
            "base": self.cylinder.base,
            "radius": self.cylinder.radius,
            "height": self.cylinder.height,
            "axis": self.cylinder.axis.as_str(),
            "bore": self.bore,
            "additive": self.additive,
            "grooves": grooves,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn edge_count(&self) -> usize {
        if self.bore.is_some() { 4 } else { 2 }
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.faces
            .get(index)
            .cloned()
            .unwrap_or_else(|| self.faces[0].clone())
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let d = self.cylinder.axis.direction();
        let outer = self.crest_radius();
        match index {
            0 => crate::primitives::disk_bounds(
                self.cylinder.base,
                scale(d, -1.0),
                outer,
                rotation,
            ),
            1 => crate::primitives::disk_bounds(
                self.cylinder.top_center(),
                d,
                outer,
                rotation,
            ),
            _ => self.rotated_bounds(rotation),
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let d = self.cylinder.axis.direction();
        let (center, radius) = match index {
            0 => (self.cylinder.base, self.cylinder.radius),
            1 => (self.cylinder.top_center(), self.cylinder.radius),
            2 => (self.cylinder.base, self.bore.unwrap_or(self.cylinder.radius)),
            _ => (
                self.cylinder.top_center(),
                self.bore.unwrap_or(self.cylinder.radius),
            ),
        };
        let _ = d;
        EdgeInfo {
            curve_type: "CIRCLE",
            type_code: 1,
            length: TAU * radius,
            center,
            radius: Some(radius),
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let d = self.cylinder.axis.direction();
        let (center, radius) = match index {
            0 => (self.cylinder.base, self.cylinder.radius),
            1 => (self.cylinder.top_center(), self.cylinder.radius),
            2 => (self.cylinder.base, self.bore.unwrap_or(self.cylinder.radius)),
            _ => (
                self.cylinder.top_center(),
                self.bore.unwrap_or(self.cylinder.radius),
            ),
        };
        crate::primitives::disk_bounds(center, d, radius, rotation)
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match index {
            0 => Some((self.cylinder.base, self.cylinder.radius, self.cylinder.axis)),
            1 => Some((
                self.cylinder.top_center(),
                self.cylinder.radius,
                self.cylinder.axis,
            )),
            2 => self
                .bore
                .map(|radius| (self.cylinder.base, radius, self.cylinder.axis)),
            _ => self.bore.map(|radius| {
                (
                    self.cylinder.top_center(),
                    radius,
                    self.cylinder.axis,
                )
            }),
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let axis = self.cylinder.axis.direction();
        let end = if dot(direction, axis) >= 0.0 {
            self.cylinder.top_center()
        } else {
            self.cylinder.base
        };
        let radial = sub(direction, scale(axis, dot(direction, axis)));
        let length = dot(radial, radial).sqrt();
        if length > 1.0e-15 {
            add(end, scale(radial, self.crest_radius() / length))
        } else {
            end
        }
    }

    pub fn feature_id(&self) -> &str {
        &self.primary_feature_id
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let base = &self.cylinder.feature_id;
        let cut = &self.primary_feature_id;
        let nz = self.z_levels.len().saturating_sub(1);
        let mut roles = vec![
            (format!("{base}/bottom"), 0usize),
            (format!("{base}/top"), 1usize),
            ("bottom".to_owned(), 0usize),
            ("top".to_owned(), 1usize),
        ];
        let outer_start = 2usize;
        let outer_end = outer_start + nz;
        for face in outer_start..outer_end.min(self.faces.len()) {
            roles.push((format!("{cut}/{}", self.role_name), face));
            roles.push((format!("{base}/side"), face));
        }
        if self.bore.is_some() {
            let inner_start = outer_end;
            let inner_end = inner_start + nz;
            for face in inner_start..inner_end.min(self.faces.len()) {
                roles.push((format!("{cut}/{}", self.role_name), face));
            }
        }
        roles
    }
}

fn cylinders_bad(cylinder: &CylinderShape) -> bool {
    !(cylinder.radius > 0.0)
        || !cylinder.radius.is_finite()
        || !(cylinder.height > 0.0)
        || !cylinder.height.is_finite()
}

fn effective_theta_segments(radius: f64) -> usize {
    let segments = crate::mesh::circle_segments(radius, crate::DEFAULT_DEFLECTION)
        .max(MIN_THETA_SEGMENTS)
        .min(MAX_THETA_SEGMENTS);
    if segments % 4 == 0 {
        segments
    } else {
        ((segments + 3) / 4 * 4).min(MAX_THETA_SEGMENTS)
    }
}

fn build_z_levels(cylinder: &CylinderShape, grooves: &[HelixGroove]) -> Vec<f64> {
    let height = cylinder.height;
    let d = cylinder.axis.direction();
    let mut levels = vec![0.0, height];
    for groove in grooves {
        let c_ax = dot(sub(groove.center, cylinder.base), d);
        // Polygon sweeps are untrimmed and reach past the helix span by the
        // profile's axial extent.
        let (reach_low, reach_high) = if groove.profile.is_some() {
            (groove.y_min.min(0.0), groove.height + groove.y_max.max(0.0))
        } else {
            (0.0, groove.height)
        };
        let start = (c_ax + reach_low).max(0.0);
        let end = (c_ax + reach_high).min(height);
        if end <= start + 1.0e-9 {
            continue;
        }
        let width = groove.y_max - groove.y_min;
        let span = end - start;
        let mut step = (groove.lead / 4.0).min(width / 2.0);
        if step <= 1.0e-9 {
            step = span / 8.0;
        }
        if span / step > MAX_Z_INTERVALS as f64 {
            step = span / MAX_Z_INTERVALS as f64;
        }
        let count = (span / step).ceil().max(1.0) as usize;
        for index in 0..=count {
            let z = (start + index as f64 * step).min(end);
            levels.push(z);
        }
        levels.push(end);
    }
    levels.sort_by(|a, b| a.total_cmp(b));
    let mut deduped: Vec<f64> = Vec::with_capacity(levels.len());
    for level in levels {
        if deduped
            .last()
            .is_none_or(|last| (level - *last).abs() > 1.0e-9)
        {
            deduped.push(level);
        }
    }
    if deduped.len().saturating_sub(1) < MIN_Z_INTERVALS {
        for index in 1..MIN_Z_INTERVALS {
            let z = height * index as f64 / MIN_Z_INTERVALS as f64;
            if deduped
                .iter()
                .all(|existing| (z - *existing).abs() > 1.0e-9)
            {
                deduped.push(z);
            }
        }
        deduped.sort_by(|a, b| a.total_cmp(b));
    }
    deduped
}
