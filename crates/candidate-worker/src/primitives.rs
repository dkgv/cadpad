//! Additive analytic primitives (box, cylinder, sphere, truncated cone),
//! their exact mass properties, face/edge metadata and role mapping.
use crate::fillet::FilletedShape;
use crate::imported::ImportedShape;
use crate::geometry::{
    Bounds, BoxShape, MassProperties, Mat3, add, build_mesh_data, distance, dot, normalize, scale,
    sha256_hex, sub,
};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment, RevolveShape};
use crate::rotor::{CircularBladesShape, RotorShape};
use crate::sweep_loft::{HelixSweepShape, LoftShape, SweepShape};
use crate::thread::ThreadedCylinderShape;
use serde_json::json;
use std::f64::consts::PI;

pub const SURFACE_PLANE: u32 = 0;
pub const SURFACE_CYLINDER: u32 = 1;
pub const SURFACE_CONE: u32 = 2;
pub const SURFACE_SPHERE: u32 = 3;
pub const SURFACE_TORUS: u32 = 4;

pub const CURVE_LINE: u32 = 0;
pub const CURVE_CIRCLE: u32 = 1;

/// Construction axis for cylinders and cones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
    NegX,
    NegY,
    NegZ,
}

impl Axis {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "z" => Some(Self::Z),
            "-x" => Some(Self::NegX),
            "-y" => Some(Self::NegY),
            "-z" => Some(Self::NegZ),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::NegX => "-x",
            Self::NegY => "-y",
            Self::NegZ => "-z",
        }
    }

    pub fn direction(self) -> [f64; 3] {
        match self {
            Self::X => [1.0, 0.0, 0.0],
            Self::Y => [0.0, 1.0, 0.0],
            Self::Z => [0.0, 0.0, 1.0],
            Self::NegX => [-1.0, 0.0, 0.0],
            Self::NegY => [0.0, -1.0, 0.0],
            Self::NegZ => [0.0, 0.0, -1.0],
        }
    }

    /// Right-handed local frame `(u, v, d)` with `u x v = d`, matching the
    /// reference worker's principal-axis basis.
    pub fn basis(self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        match self {
            Self::Z => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Self::NegZ => ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]),
            Self::X => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Self::NegX => ([0.0, 1.0, 0.0], [0.0, 0.0, -1.0], [-1.0, 0.0, 0.0]),
            Self::Y => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Self::NegY => ([0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::X | Self::NegX => 0,
            Self::Y | Self::NegY => 1,
            Self::Z | Self::NegZ => 2,
        }
    }
}

/// Point on a circle centered at `center`, radius `radius`, in the plane
/// normal to `axis`, parameterized counter-clockwise around `axis`.
pub fn point_on_circle(center: [f64; 3], radius: f64, axis: Axis, theta: f64) -> [f64; 3] {
    let (u, v, _) = axis.basis();
    let (sin, cos) = theta.sin_cos();
    [
        center[0] + radius * (cos * u[0] + sin * v[0]),
        center[1] + radius * (cos * u[1] + sin * v[1]),
        center[2] + radius * (cos * u[2] + sin * v[2]),
    ]
}

fn box_centroid(min: [f64; 3], max: [f64; 3]) -> [f64; 3] {
    [
        0.5 * (min[0] + max[0]),
        0.5 * (min[1] + max[1]),
        0.5 * (min[2] + max[2]),
    ]
}

/// Exact mass properties of an axis-aligned box.
pub fn box_mass_properties(min: [f64; 3], max: [f64; 3]) -> MassProperties {
    let dx = max[0] - min[0];
    let dy = max[1] - min[1];
    let dz = max[2] - min[2];
    let volume = dx * dy * dz;
    let area = 2.0 * (dx * dy + dx * dz + dy * dz);
    let ix = volume * (dy * dy + dz * dz) / 12.0;
    let iy = volume * (dx * dx + dz * dz) / 12.0;
    let iz = volume * (dx * dx + dy * dy) / 12.0;
    MassProperties {
        volume,
        area,
        centroid: box_centroid(min, max),
        inertia: [[ix, 0.0, 0.0], [0.0, iy, 0.0], [0.0, 0.0, iz]],
    }
}

/// Exact mass properties of a cylinder from `base` along `axis`.
pub fn cylinder_mass_properties(
    base: [f64; 3],
    radius: f64,
    height: f64,
    axis: Axis,
) -> MassProperties {
    let d = axis.direction();
    let volume = PI * radius * radius * height;
    let area = 2.0 * PI * radius * height + 2.0 * PI * radius * radius;
    let centroid = add(base, scale(d, height * 0.5));
    let transverse = volume * (radius * radius / 4.0 + height * height / 12.0);
    let axial = volume * radius * radius / 2.0;
    let mut inertia = [[0.0; 3]; 3];
    for (index, entry) in inertia.iter_mut().enumerate() {
        entry[index] = if index == axis.index() {
            axial
        } else {
            transverse
        };
    }
    MassProperties {
        volume,
        area,
        centroid,
        inertia,
    }
}

/// Exact mass properties of a sphere.
pub fn sphere_mass_properties(center: [f64; 3], radius: f64) -> MassProperties {
    let volume = 4.0 * PI * radius * radius * radius / 3.0;
    let area = 4.0 * PI * radius * radius;
    let moment = volume * radius * radius * 2.0 / 5.0;
    MassProperties {
        volume,
        area,
        centroid: center,
        inertia: [[moment, 0.0, 0.0], [0.0, moment, 0.0], [0.0, 0.0, moment]],
    }
}

/// Exact mass properties of a truncated cone (frustum) from `base` along
/// `axis`, with `bottom_radius` at `base` and `top_radius` at `base + height`.
pub fn cone_mass_properties(
    base: [f64; 3],
    bottom_radius: f64,
    top_radius: f64,
    height: f64,
    axis: Axis,
) -> MassProperties {
    let r0 = bottom_radius;
    let r1 = top_radius;
    let delta = r1 - r0;
    let sum_r2 = r0 * r0 + r0 * r1 + r1 * r1;
    let volume = PI * height * sum_r2 / 3.0;
    let slant = (height * height + delta * delta).sqrt();
    let area = PI * (r0 + r1) * slant + PI * r0 * r0 + PI * r1 * r1;

    let centroid_factor = (r0 * r0 + 2.0 * r0 * r1 + 3.0 * r1 * r1) / (4.0 * sum_r2);
    let d = axis.direction();
    let centroid = add(base, scale(d, height * centroid_factor));

    // Integrals over t in [0, 1] with r(t) = r0 + delta*t.
    let i2 = sum_r2 / 3.0;
    let i1 = r0 * r0 / 2.0 + 2.0 * r0 * delta / 3.0 + delta * delta / 4.0;
    let iz2 = r0 * r0 / 3.0 + r0 * delta / 2.0 + delta * delta / 5.0;
    let r4 = r0.powi(4)
        + 2.0 * r0.powi(3) * delta
        + 2.0 * r0 * r0 * delta * delta
        + r0 * delta.powi(3)
        + delta.powi(4) / 5.0;
    let j_axis = PI * height * r4 / 2.0;
    let axial_centered = j_axis;
    let transverse_centered = j_axis / 2.0 + PI * height.powi(3) * (iz2 - i1 * i1 / i2);
    let mut inertia = [[0.0; 3]; 3];
    for (index, entry) in inertia.iter_mut().enumerate() {
        entry[index] = if index == axis.index() {
            axial_centered
        } else {
            transverse_centered
        };
    }
    MassProperties {
        volume,
        area,
        centroid,
        inertia,
    }
}

#[derive(Clone, Debug)]
pub struct CylinderShape {
    pub base: [f64; 3],
    pub radius: f64,
    pub height: f64,
    pub axis: Axis,
    pub feature_id: String,
}

impl CylinderShape {
    pub fn new(base: [f64; 3], radius: f64, height: f64, axis: Axis, feature_id: &str) -> Self {
        Self {
            base,
            radius,
            height,
            axis,
            feature_id: feature_id.to_owned(),
        }
    }

    pub fn top_center(&self) -> [f64; 3] {
        let d = self.axis.direction();
        add(self.base, scale(d, self.height))
    }

    pub fn volume(&self) -> f64 {
        PI * self.radius * self.radius * self.height
    }

    pub fn area(&self) -> f64 {
        2.0 * PI * self.radius * self.height + 2.0 * PI * self.radius * self.radius
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.mass_properties().centroid
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        cylinder_mass_properties(self.base, self.radius, self.height, self.axis)
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "cylinder",
            "base": self.base,
            "radius": self.radius,
            "height": self.height,
            "axis": self.axis.as_str(),
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let d = self.axis.direction();
        let p0 = self.base;
        let p1 = self.top_center();
        let q0 = rotation.mul_vec(p0);
        let q1 = rotation.mul_vec(p1);
        let dr = rotation.mul_vec(d);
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
}

/// Exact axis-aligned (or principal-axis) cylinder minus one cylindrical
/// through hole parallel to the cylinder axis. The hole may be coaxial or
/// off-axis, but must lie fully inside the cylinder cross-section.
#[derive(Clone, Debug)]
pub struct CylinderWithHoleShape {
    pub cylinder: CylinderShape,
    pub hole: HoleSpec,
}

impl CylinderWithHoleShape {
    pub fn new(cylinder: CylinderShape, hole: HoleSpec) -> Self {
        Self { cylinder, hole }
    }

    pub fn hole_base(&self) -> [f64; 3] {
        let mut point = self.hole.at;
        point[self.cylinder.axis.index()] = self.cylinder.base[self.cylinder.axis.index()];
        point
    }

    pub fn hole_top_center(&self) -> [f64; 3] {
        add(
            self.hole_base(),
            scale(self.cylinder.axis.direction(), self.cylinder.height),
        )
    }

    fn hole_mid_center(&self) -> [f64; 3] {
        add(
            self.hole_base(),
            scale(self.cylinder.axis.direction(), self.cylinder.height * 0.5),
        )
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

    /// The same solid expressed as an extruded circular profile with an
    /// offset circular inner loop, used for exact mass integrals and meshing.
    pub fn extrude_shape(&self) -> ExtrudeShape {
        let axis = self.cylinder.axis;
        let (u, v, _) = Self::extrude_frame(axis);
        let delta = sub(self.hole_base(), self.cylinder.base);
        let hole_center = [dot(delta, u), dot(delta, v)];
        let circle = |center: [f64; 2], radius: f64, sweep: f64| ProfileLoop {
            segments: vec![ProfileSegment::Arc {
                center,
                radius,
                start_angle: 0.0,
                sweep,
                start: [center[0] + radius, center[1]],
                end: [center[0] + radius, center[1]],
            }],
        };
        let profile = Profile {
            outer: circle([0.0, 0.0], self.cylinder.radius, 2.0 * PI),
            holes: vec![circle(hole_center, self.hole.radius, -2.0 * PI)],
        };
        ExtrudeShape::new(
            profile,
            self.cylinder.base,
            axis,
            self.cylinder.height,
            false,
            &self.cylinder.feature_id,
        )
    }

    pub fn volume(&self) -> f64 {
        PI * (self.cylinder.radius * self.cylinder.radius
            - self.hole.radius * self.hole.radius)
            * self.cylinder.height
    }

    pub fn area(&self) -> f64 {
        self.cylinder.area() - 2.0 * PI * self.hole.radius * self.hole.radius
            + 2.0 * PI * self.hole.radius * self.cylinder.height
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.mass_properties().centroid
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        let mut mass = self.extrude_shape().mass_properties();
        mass.area = self.area();
        mass
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "cylinder_with_hole",
            "base": self.cylinder.base,
            "radius": self.cylinder.radius,
            "height": self.cylinder.height,
            "axis": self.cylinder.axis.as_str(),
            "hole": {
                "axis": self.hole.axis.as_str(),
                "at": self.hole.at,
                "radius": self.hole.radius,
                "through": self.hole.through,
            },
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.cylinder.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        4
    }

    pub fn edge_count(&self) -> usize {
        4
    }

    fn cap_center(&self, top: bool) -> [f64; 3] {
        let outer_center = if top {
            self.cylinder.top_center()
        } else {
            self.cylinder.base
        };
        let hole_center = if top {
            self.hole_top_center()
        } else {
            self.hole_base()
        };
        let outer_area = PI * self.cylinder.radius * self.cylinder.radius;
        let hole_area = PI * self.hole.radius * self.hole.radius;
        let area = outer_area - hole_area;
        [
            (outer_area * outer_center[0] - hole_area * hole_center[0]) / area,
            (outer_area * outer_center[1] - hole_area * hole_center[1]) / area,
            (outer_area * outer_center[2] - hole_area * hole_center[2]) / area,
        ]
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let radius = self.cylinder.radius;
        let hole_radius = self.hole.radius;
        let d = self.cylinder.axis.direction();
        let outer_circle = 2.0 * PI * radius;
        let hole_circle = 2.0 * PI * hole_radius;
        match index {
            0 => FaceInfo {
                surface_type: "CYLINDER",
                type_code: SURFACE_CYLINDER,
                area: 2.0 * PI * radius * self.cylinder.height,
                perimeter: 2.0 * outer_circle,
                curved_perimeter: 2.0 * outer_circle,
                center: add(
                    self.cylinder.base,
                    scale(d, self.cylinder.height * 0.5),
                ),
                normal: None,
                radius: Some(radius),
                bottom_radius: None,
                top_radius: None,
            },
            1 => FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * (radius * radius - hole_radius * hole_radius),
                perimeter: outer_circle + hole_circle,
                curved_perimeter: outer_circle + hole_circle,
                center: self.cap_center(true),
                normal: Some(d),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            },
            2 => FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area: PI * (radius * radius - hole_radius * hole_radius),
                perimeter: outer_circle + hole_circle,
                curved_perimeter: outer_circle + hole_circle,
                center: self.cap_center(false),
                normal: Some(scale(d, -1.0)),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            },
            _ => FaceInfo {
                surface_type: "CYLINDER",
                type_code: SURFACE_CYLINDER,
                area: 2.0 * PI * hole_radius * self.cylinder.height,
                perimeter: 2.0 * hole_circle,
                curved_perimeter: 2.0 * hole_circle,
                center: self.hole_mid_center(),
                normal: None,
                radius: Some(hole_radius),
                bottom_radius: None,
                top_radius: None,
            },
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let (center, radius) = match index {
            0 => (self.cylinder.base, self.cylinder.radius),
            1 => (self.cylinder.top_center(), self.cylinder.radius),
            2 => (self.hole_base(), self.hole.radius),
            _ => (self.hole_top_center(), self.hole.radius),
        };
        EdgeInfo {
            curve_type: "CIRCLE",
            type_code: CURVE_CIRCLE,
            length: 2.0 * PI * radius,
            center,
            radius: Some(radius),
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let d = self.cylinder.axis.direction();
        match index {
            0 => self.cylinder.rotated_bounds(rotation),
            1 => disk_bounds(
                self.cylinder.top_center(),
                d,
                self.cylinder.radius,
                rotation,
            ),
            2 => disk_bounds(self.cylinder.base, scale(d, -1.0), self.cylinder.radius, rotation),
            _ => {
                let hole_cylinder = CylinderShape::new(
                    self.hole_base(),
                    self.hole.radius,
                    self.cylinder.height,
                    self.cylinder.axis,
                    &self.hole.feature_id,
                );
                hole_cylinder.rotated_bounds(rotation)
            }
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let center = match index {
            0 => self.cylinder.base,
            1 => self.cylinder.top_center(),
            2 => self.hole_base(),
            _ => self.hole_top_center(),
        };
        let radius = if index < 2 {
            self.cylinder.radius
        } else {
            self.hole.radius
        };
        disk_bounds(center, self.cylinder.axis.direction(), radius, rotation)
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        let center = match index {
            0 => self.cylinder.base,
            1 => self.cylinder.top_center(),
            2 => self.hole_base(),
            _ => self.hole_top_center(),
        };
        let radius = if index < 2 {
            self.cylinder.radius
        } else {
            self.hole.radius
        };
        Some((center, radius, self.cylinder.axis))
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let cylinder = &self.cylinder;
        let mut roles = vec![
            (format!("{}/side", cylinder.feature_id), 0usize),
            (format!("{}/top", cylinder.feature_id), 1),
            (format!("{}/bottom", cylinder.feature_id), 2),
            ("top".to_owned(), 1),
            ("bottom".to_owned(), 2),
            (format!("{}/wall", self.hole.feature_id), 3),
        ];
        roles.sort_by(|a, b| a.0.cmp(&b.0));
        roles
    }
}

#[derive(Clone, Debug)]
pub struct SphereShape {
    pub center: [f64; 3],
    pub radius: f64,
    pub feature_id: String,
}

impl SphereShape {
    pub fn new(center: [f64; 3], radius: f64, feature_id: &str) -> Self {
        Self {
            center,
            radius,
            feature_id: feature_id.to_owned(),
        }
    }

    pub fn volume(&self) -> f64 {
        4.0 * PI * self.radius * self.radius * self.radius / 3.0
    }

    pub fn area(&self) -> f64 {
        4.0 * PI * self.radius * self.radius
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.center
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        sphere_mass_properties(self.center, self.radius)
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "sphere",
            "center": self.center,
            "radius": self.radius,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let center = rotation.mul_vec(self.center);
        Bounds::from_min_max(
            [
                center[0] - self.radius,
                center[1] - self.radius,
                center[2] - self.radius,
            ],
            [
                center[0] + self.radius,
                center[1] + self.radius,
                center[2] + self.radius,
            ],
        )
    }
}

#[derive(Clone, Debug)]
pub struct ConeShape {
    pub base: [f64; 3],
    pub bottom_radius: f64,
    pub top_radius: f64,
    pub height: f64,
    pub axis: Axis,
    pub feature_id: String,
}

impl ConeShape {
    pub fn new(
        base: [f64; 3],
        bottom_radius: f64,
        top_radius: f64,
        height: f64,
        axis: Axis,
        feature_id: &str,
    ) -> Self {
        Self {
            base,
            bottom_radius,
            top_radius,
            height,
            axis,
            feature_id: feature_id.to_owned(),
        }
    }

    pub fn top_center(&self) -> [f64; 3] {
        let d = self.axis.direction();
        add(self.base, scale(d, self.height))
    }

    pub fn slant(&self) -> f64 {
        let delta = self.top_radius - self.bottom_radius;
        (self.height * self.height + delta * delta).sqrt()
    }

    pub fn volume(&self) -> f64 {
        let (r0, r1) = (self.bottom_radius, self.top_radius);
        PI * self.height * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0
    }

    pub fn area(&self) -> f64 {
        let (r0, r1) = (self.bottom_radius, self.top_radius);
        PI * (r0 + r1) * self.slant() + PI * r0 * r0 + PI * r1 * r1
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.mass_properties().centroid
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        cone_mass_properties(
            self.base,
            self.bottom_radius,
            self.top_radius,
            self.height,
            self.axis,
        )
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "cone",
            "base": self.base,
            "bottom_radius": self.bottom_radius,
            "top_radius": self.top_radius,
            "height": self.height,
            "axis": self.axis.as_str(),
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let d = self.axis.direction();
        let q0 = rotation.mul_vec(self.base);
        let q1 = rotation.mul_vec(self.top_center());
        let dr = rotation.mul_vec(d);
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for index in 0..3 {
            let radial = (1.0 - dr[index] * dr[index]).max(0.0).sqrt();
            let e0 = self.bottom_radius * radial;
            let e1 = self.top_radius * radial;
            min[index] = (q0[index] - e0).min(q1[index] - e1);
            max[index] = (q0[index] + e0).max(q1[index] + e1);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn top_face(&self) -> Option<usize> {
        (self.top_radius > 0.0).then_some(1)
    }

    pub fn bottom_face(&self) -> Option<usize> {
        if self.bottom_radius <= 0.0 {
            return None;
        }
        Some(if self.top_radius > 0.0 { 2 } else { 1 })
    }

    pub fn bottom_edge(&self) -> Option<usize> {
        (self.bottom_radius > 0.0).then_some(0)
    }

    pub fn top_edge(&self) -> Option<usize> {
        if self.top_radius <= 0.0 {
            return None;
        }
        Some(if self.bottom_radius > 0.0 { 1 } else { 0 })
    }

    pub fn face_count(&self) -> usize {
        1 + usize::from(self.top_radius > 0.0) + usize::from(self.bottom_radius > 0.0)
    }

    pub fn edge_count(&self) -> usize {
        usize::from(self.top_radius > 0.0) + usize::from(self.bottom_radius > 0.0)
    }

    pub fn side_area(&self) -> f64 {
        PI * (self.bottom_radius + self.top_radius) * self.slant()
    }

    pub fn side_centroid(&self) -> [f64; 3] {
        let (r0, r1) = (self.bottom_radius, self.top_radius);
        let total = r0 + r1;
        let factor = if total > 0.0 {
            (r0 + 2.0 * r1) / (3.0 * total)
        } else {
            0.5
        };
        add(
            self.base,
            scale(self.axis.direction(), self.height * factor),
        )
    }
}

/// One through hole cut into a box primitive. `at` carries the axis location:
/// the coordinates perpendicular to `axis` fix the hole centre; the coordinate
/// along `axis` is ignored for a through cut.
#[derive(Clone, Debug)]
pub struct HoleSpec {
    pub feature_id: String,
    pub at: [f64; 3],
    pub radius: f64,
    pub axis: Axis,
    pub through: bool,
    pub depth: Option<f64>,
}

impl HoleSpec {
    pub fn positive_axis(&self) -> Axis {
        match self.axis {
            Axis::X | Axis::NegX => Axis::X,
            Axis::Y | Axis::NegY => Axis::Y,
            Axis::Z | Axis::NegZ => Axis::Z,
        }
    }

    pub fn axis_index(&self) -> usize {
        self.positive_axis().index()
    }

    /// Index of the in-plane `u` and `v` world axes for the canonical hole
    /// axis. Both are positive coordinate directions so `u x v = axis`.
    pub fn uv_indices(&self) -> (usize, usize) {
        let (u, v, _) = self.positive_axis().basis();
        let pick = |vector: [f64; 3]| (0..3).find(|&index| vector[index].abs() > 0.5).unwrap_or(0);
        (pick(u), pick(v))
    }

    pub fn center_on_plane(&self, base: &BoxShape, at_max: bool) -> [f64; 3] {
        let axis = self.axis_index();
        let mut point = self.at;
        point[axis] = if at_max {
            base.max[axis]
        } else {
            base.min[axis]
        };
        point
    }

    pub fn span(&self, base: &BoxShape) -> f64 {
        let axis = self.axis_index();
        base.max[axis] - base.min[axis]
    }
}

/// A box with one cylindrical through hole cut along a principal axis.
#[derive(Clone, Debug)]
pub struct HoledBoxShape {
    pub base: BoxShape,
    pub hole: HoleSpec,
}

pub(crate) fn parallel_axis_shift(
    inertia: [[f64; 3]; 3],
    mass: f64,
    offset: [f64; 3],
) -> [[f64; 3]; 3] {
    let squared = dot(offset, offset);
    let mut out = inertia;
    for row in 0..3 {
        for col in 0..3 {
            let term = if row == col {
                squared - offset[row] * offset[row]
            } else {
                -offset[row] * offset[col]
            };
            out[row][col] += mass * term;
        }
    }
    out
}

impl HoledBoxShape {
    pub fn hole_extent(&self) -> f64 {
        self.hole.span(&self.base)
    }

    pub fn wall_face(&self) -> usize {
        6
    }

    /// Rectangle bounds in the hole-plane `(u, v)` frame relative to the hole
    /// centre.
    pub fn rect_bounds_uv(&self) -> [f64; 4] {
        let (ui, vi) = self.hole.uv_indices();
        let center_u = self.hole.at[ui];
        let center_v = self.hole.at[vi];
        [
            self.base.min[ui] - center_u,
            self.base.max[ui] - center_u,
            self.base.min[vi] - center_v,
            self.base.max[vi] - center_v,
        ]
    }

    /// Map a hole-plane `(u, v)` point to the min or max box plane. Boundary
    /// coordinates snap to the exact box face coordinate so planar faces and
    /// side walls share bit-identical vertices.
    pub fn map_uv_3d(&self, at_max: bool, uv: [f64; 2]) -> [f64; 3] {
        let (ui, vi) = self.hole.uv_indices();
        let [min_u, max_u, min_v, max_v] = self.rect_bounds_uv();
        let mut point = self.hole.center_on_plane(&self.base, at_max);
        let snap = |value: f64, low: f64, high: f64, lo: f64, hi: f64, center: f64| {
            if (value - low).abs() <= 1.0e-12 {
                lo
            } else if (value - high).abs() <= 1.0e-12 {
                hi
            } else {
                center + value
            }
        };
        point[ui] = snap(
            uv[0],
            min_u,
            max_u,
            self.base.min[ui],
            self.base.max[ui],
            self.hole.at[ui],
        );
        point[vi] = snap(
            uv[1],
            min_v,
            max_v,
            self.base.min[vi],
            self.base.max[vi],
            self.hole.at[vi],
        );
        point
    }

    /// Local circle opening centre and radius when `face_index` is one of the
    /// two faces pierced by the hole.
    pub fn face_circle_opening(&self, face_index: usize) -> Option<([f64; 3], f64)> {
        let axis = self.hole.axis_index();
        if face_index == 2 * axis {
            Some((
                self.hole.center_on_plane(&self.base, false),
                self.hole.radius,
            ))
        } else if face_index == 2 * axis + 1 {
            Some((
                self.hole.center_on_plane(&self.base, true),
                self.hole.radius,
            ))
        } else {
            None
        }
    }

    fn face_area(&self, index: usize) -> f64 {
        let axis = self.hole.axis_index();
        let mut area = self.base.face_areas()[index];
        if index == 2 * axis || index == 2 * axis + 1 {
            area -= PI * self.hole.radius * self.hole.radius;
        }
        area
    }

    fn face_perimeter(&self, index: usize) -> f64 {
        let axis = self.hole.axis_index();
        let mut perimeter = self.base.face_perimeters()[index];
        if index == 2 * axis || index == 2 * axis + 1 {
            perimeter += 2.0 * PI * self.hole.radius;
        }
        perimeter
    }

    fn face_curved_perimeter(&self, index: usize) -> f64 {
        let axis = self.hole.axis_index();
        if index == 2 * axis || index == 2 * axis + 1 {
            2.0 * PI * self.hole.radius
        } else {
            0.0
        }
    }

    pub fn volume(&self) -> f64 {
        self.base.volume() - PI * self.hole.radius * self.hole.radius * self.hole_extent()
    }

    pub fn area(&self) -> f64 {
        let r = self.hole.radius;
        self.base.area() - 2.0 * PI * r * r + 2.0 * PI * r * self.hole_extent()
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.mass_properties().centroid
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        let base_mass = self.base.mass_properties();
        let axis = self.hole.positive_axis();
        let span = self.hole_extent();
        let hole_base = self.hole.center_on_plane(&self.base, false);
        let hole_mass = cylinder_mass_properties(hole_base, self.hole.radius, span, axis);
        let volume = base_mass.volume - hole_mass.volume;
        let centroid = [
            (base_mass.volume * base_mass.centroid[0] - hole_mass.volume * hole_mass.centroid[0])
                / volume,
            (base_mass.volume * base_mass.centroid[1] - hole_mass.volume * hole_mass.centroid[1])
                / volume,
            (base_mass.volume * base_mass.centroid[2] - hole_mass.volume * hole_mass.centroid[2])
                / volume,
        ];
        let base_shifted = parallel_axis_shift(
            base_mass.inertia,
            base_mass.volume,
            sub(base_mass.centroid, centroid),
        );
        let hole_shifted = parallel_axis_shift(
            hole_mass.inertia,
            hole_mass.volume,
            sub(hole_mass.centroid, centroid),
        );
        let mut inertia = [[0.0; 3]; 3];
        for row in 0..3 {
            for col in 0..3 {
                inertia[row][col] = base_shifted[row][col] - hole_shifted[row][col];
            }
        }
        MassProperties {
            volume,
            area: self.area(),
            centroid,
            inertia,
        }
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "box_with_hole",
            "min": self.base.min,
            "max": self.base.max,
            "hole": {
                "axis": self.hole.axis.as_str(),
                "at": self.hole.at,
                "radius": self.hole.radius,
                "through": self.hole.through,
                "depth": self.hole.depth,
            },
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.base.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        7
    }

    pub fn edge_count(&self) -> usize {
        14
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let axis = self.hole.axis_index();
        if index < 6 {
            let corners = self.base.face_corners(index);
            let mut center = [
                0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
            ];
            let area = self.face_area(index);
            if let Some((hole_center, radius)) = self.face_circle_opening(index) {
                let rect_area = self.base.face_areas()[index];
                let circle_area = PI * radius * radius;
                for coord in 0..3 {
                    center[coord] =
                        (rect_area * center[coord] - circle_area * hole_center[coord]) / area;
                }
            }
            FaceInfo {
                surface_type: "PLANE",
                type_code: SURFACE_PLANE,
                area,
                perimeter: self.face_perimeter(index),
                curved_perimeter: self.face_curved_perimeter(index),
                center,
                normal: Some(BoxShape::face_normals()[index]),
                radius: None,
                bottom_radius: None,
                top_radius: None,
            }
        } else {
            let radius = self.hole.radius;
            let span = self.hole_extent();
            let mut center = self.hole.center_on_plane(&self.base, false);
            center[axis] = 0.5 * (self.base.min[axis] + self.base.max[axis]);
            let circle = 2.0 * PI * radius;
            FaceInfo {
                surface_type: "CYLINDER",
                type_code: SURFACE_CYLINDER,
                area: 2.0 * PI * radius * span,
                perimeter: 2.0 * circle,
                curved_perimeter: 2.0 * circle,
                center,
                normal: None,
                radius: Some(radius),
                bottom_radius: None,
                top_radius: None,
            }
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        if index < 12 {
            let (a, b) = self.base.edge_endpoints(index);
            EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: distance(a, b),
                center: scale(add(a, b), 0.5),
                radius: None,
            }
        } else {
            let at_max = index == 13;
            EdgeInfo {
                curve_type: "CIRCLE",
                type_code: CURVE_CIRCLE,
                length: 2.0 * PI * self.hole.radius,
                center: self.hole.center_on_plane(&self.base, at_max),
                radius: Some(self.hole.radius),
            }
        }
    }

    pub fn face_normal(&self, index: usize) -> Option<[f64; 3]> {
        if index < 6 {
            Some(BoxShape::face_normals()[index])
        } else {
            None
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 6 {
            Bounds::from_points(
                self.base
                    .face_corners(index)
                    .into_iter()
                    .map(|point| rotation.mul_vec(point)),
            )
        } else {
            let cylinder = CylinderShape::new(
                self.hole.center_on_plane(&self.base, false),
                self.hole.radius,
                self.hole_extent(),
                self.hole.positive_axis(),
                &self.hole.feature_id,
            );
            cylinder.rotated_bounds(rotation)
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        if index < 12 {
            let (a, b) = self.base.edge_endpoints(index);
            Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
        } else {
            disk_bounds(
                self.hole.center_on_plane(&self.base, index == 13),
                self.hole.positive_axis().direction(),
                self.hole.radius,
                rotation,
            )
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        if index < 12 {
            return None;
        }
        Some((
            self.hole.center_on_plane(&self.base, index == 13),
            self.hole.radius,
            self.hole.positive_axis(),
        ))
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        if index < 12 {
            Some(self.base.edge_endpoints(index))
        } else {
            None
        }
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let base_feature = self.base.feature_id.clone();
        let mut roles = Vec::new();
        for (role, face) in [
            ("x_min", 0usize),
            ("x_max", 1),
            ("y_min", 2),
            ("y_max", 3),
            ("bottom", 4),
            ("top", 5),
        ] {
            roles.push((format!("{base_feature}/{role}"), face));
        }
        roles.push(("bottom".to_owned(), 4));
        roles.push(("top".to_owned(), 5));
        roles.push((format!("{}/wall", self.hole.feature_id), self.wall_face()));
        roles.push((format!("{}/top", self.hole.feature_id), 5));
        roles.push((format!("{}/bottom", self.hole.feature_id), 4));
        roles
    }
}

/// Exact face description in part-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceInfo {
    pub surface_type: &'static str,
    pub type_code: u32,
    pub area: f64,
    pub perimeter: f64,
    pub curved_perimeter: f64,
    pub center: [f64; 3],
    pub normal: Option<[f64; 3]>,
    pub radius: Option<f64>,
    pub bottom_radius: Option<f64>,
    pub top_radius: Option<f64>,
}

/// Exact edge description in part-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeInfo {
    pub curve_type: &'static str,
    pub type_code: u32,
    pub length: f64,
    pub center: [f64; 3],
    pub radius: Option<f64>,
}

impl BoxShape {
    pub fn centroid(&self) -> [f64; 3] {
        box_centroid(self.min, self.max)
    }

    pub fn inertia(&self) -> [[f64; 3]; 3] {
        self.mass_properties().inertia
    }

    pub fn mass_properties(&self) -> MassProperties {
        box_mass_properties(self.min, self.max)
    }
}

pub(crate) fn disk_bounds(
    center: [f64; 3],
    normal: [f64; 3],
    radius: f64,
    rotation: Mat3,
) -> Bounds {
    let c = rotation.mul_vec(center);
    let n = normalize(rotation.mul_vec(normal));
    let mut min = [0.0; 3];
    let mut max = [0.0; 3];
    for index in 0..3 {
        let extent = radius * (1.0 - n[index] * n[index]).max(0.0).sqrt();
        min[index] = c[index] - extent;
        max[index] = c[index] + extent;
    }
    Bounds::from_min_max(min, max)
}

#[derive(Clone, Debug)]
pub enum Shape {
    Box(BoxShape),
    BoxWithHoles(HoledBoxShape),
    FeatureBox(crate::features::FeatureBoxShape),
    Cylinder(CylinderShape),
    CylinderWithHole(CylinderWithHoleShape),
    Sphere(SphereShape),
    Cone(ConeShape),
    Extrude(ExtrudeShape),
    Revolve(RevolveShape),
    Sweep(SweepShape),
    HelixSweep(HelixSweepShape),
    ThreadedCylinder(ThreadedCylinderShape),
    Loft(LoftShape),
    ChamferedBox(crate::finish::ChamferedBoxShape),
    ChamferedHoledBox(crate::finish::ChamferedHoledBoxShape),
    FilletedExtrude(crate::finish::FilletedExtrudeShape),
    Filleted(Box<FilletedShape>),
    ProfiledBox(crate::finish::ProfiledBoxShape),
    ShellBox(crate::shell::ShellBoxShape),
    ShellPrism(crate::shell::ShellPrismShape),
    BooleanBox(crate::booleans::BooleanBoxShape),
    BoxSphereIntersection(crate::intersections::BoxSphereIntersectionShape),
    CylinderIntersection(crate::intersections::PerpendicularCylindersShape),
    Compound(crate::compound::CompoundShape),
    Transformed(Box<crate::transform::TransformedShape>),
    Rotor(RotorShape),
    CircularBlades(CircularBladesShape),
    Imported(ImportedShape),
    /// General kernel B-rep: arbitrary topology with exact typed geometry.
    Brep(Box<crate::brep::BrepShape>),
}

impl Shape {
    pub fn feature_id(&self) -> &str {
        match self {
            Self::Box(shape) => &shape.feature_id,
            Self::BoxWithHoles(shape) => &shape.base.feature_id,
            Self::FeatureBox(shape) => &shape.base.feature_id,
            Self::Cylinder(shape) => &shape.feature_id,
            Self::CylinderWithHole(shape) => &shape.cylinder.feature_id,
            Self::Sphere(shape) => &shape.feature_id,
            Self::Cone(shape) => &shape.feature_id,
            Self::Extrude(shape) => &shape.feature_id,
            Self::Revolve(shape) => &shape.feature_id,
            Self::Sweep(shape) => shape.feature_id(),
            Self::HelixSweep(shape) => shape.feature_id(),
            Self::ThreadedCylinder(shape) => shape.feature_id(),
            Self::Loft(shape) => shape.feature_id(),
            Self::ChamferedBox(shape) => shape.feature_id(),
            Self::ChamferedHoledBox(shape) => shape.feature_id(),
            Self::FilletedExtrude(shape) => shape.feature_id(),
            Self::Filleted(shape) => shape.feature_id(),
            Self::ProfiledBox(shape) => shape.feature_id(),
            Self::ShellBox(shape) => shape.feature_id(),
            Self::ShellPrism(shape) => shape.feature_id(),
            Self::BooleanBox(shape) => shape.feature_id(),
            Self::BoxSphereIntersection(shape) => shape.feature_id(),
            Self::CylinderIntersection(shape) => shape.feature_id(),
            Self::Compound(shape) => shape.feature_id(),
            Self::Transformed(shape) => shape.feature_id(),
            Self::Rotor(shape) => shape.feature_id(),
            Self::CircularBlades(shape) => shape.feature_id(),
            Self::Imported(shape) => &shape.feature_id,
            Self::Brep(shape) => &shape.feature_id,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Box(_) => "box",
            Self::BoxWithHoles(_) => "box",
            Self::FeatureBox(_) => "box",
            Self::Cylinder(_) | Self::CylinderWithHole(_) => "cylinder",
            Self::Sphere(_) => "sphere",
            Self::Cone(_) => "cone",
            Self::Extrude(_) => "extrude",
            Self::Revolve(_) => "revolve",
            Self::Sweep(_) => "sweep",
            Self::HelixSweep(_) => "sweep",
            Self::ThreadedCylinder(_) => "thread",
            Self::Loft(_) => "loft",
            Self::ChamferedBox(_) => "box",
            Self::ChamferedHoledBox(_) => "box",
            Self::FilletedExtrude(_) => "extrude",
            Self::Filleted(shape) => shape.kind(),
            Self::ProfiledBox(_) => "box",
            Self::ShellBox(_) => "box",
            Self::ShellPrism(_) => "shell",
            Self::BooleanBox(_) => "box",
            Self::BoxSphereIntersection(_) => "box",
            Self::CylinderIntersection(_) => "cylinder",
            Self::Compound(_) => "compound",
            Self::Transformed(shape) => shape.inner.kind(),
            Self::Rotor(_) => "rotor",
            Self::CircularBlades(_) => "circular_blades",
            Self::Imported(_) => "imported_step",
            Self::Brep(_) => "brep",
        }
    }

    pub fn solid_count(&self) -> usize {
        match self {
            Self::Brep(shape) => shape.solid_count(),
            Self::BooleanBox(shape) => shape.solid_count(),
            Self::Compound(shape) => shape.solid_count(),
            Self::Transformed(shape) => shape.solid_count(),
            _ => 1,
        }
    }

    pub fn shell_count(&self) -> usize {
        match self {
            Self::Brep(shape) => shape.shell_count(),
            Self::BooleanBox(shape) => shape.shell_count(),
            Self::Compound(shape) => shape.solid_count(),
            Self::Transformed(shape) => shape.solid_count(),
            _ => self.solid_count(),
        }
    }

    /// Topological closure reported in the part summary. Analytic legacy
    /// shapes are closed solids by construction; B-rep solids derive it from
    /// their actual shell edge uses and compounds require every child closed.
    pub fn topology_status(&self) -> (bool, usize) {
        match self {
            Self::Brep(shape) => shape.topology_status(),
            Self::Compound(shape) => {
                let mut closed = true;
                let mut loose = 0usize;
                for child in shape.shapes.iter().chain(shape.cuts.iter()) {
                    let (child_closed, child_loose) = child.topology_status();
                    closed &= child_closed;
                    loose += child_loose;
                }
                (closed, loose)
            }
            Self::Transformed(shape) => shape.inner.topology_status(),
            _ => (true, 0),
        }
    }

    pub fn as_box(&self) -> Option<&BoxShape> {
        match self {
            Self::Box(shape) => Some(shape),
            _ => None,
        }
    }

    pub fn fingerprint(&self) -> String {
        match self {
            Self::Box(shape) => shape.fingerprint(),
            Self::BoxWithHoles(shape) => shape.fingerprint(),
            Self::FeatureBox(shape) => shape.fingerprint(),
            Self::Cylinder(shape) => shape.fingerprint(),
            Self::CylinderWithHole(shape) => shape.fingerprint(),
            Self::Sphere(shape) => shape.fingerprint(),
            Self::Cone(shape) => shape.fingerprint(),
            Self::Extrude(shape) => shape.fingerprint(),
            Self::Revolve(shape) => shape.fingerprint(),
            Self::Sweep(shape) => shape.fingerprint(),
            Self::HelixSweep(shape) => shape.fingerprint(),
            Self::ThreadedCylinder(shape) => shape.fingerprint(),
            Self::Loft(shape) => shape.fingerprint(),
            Self::ChamferedBox(shape) => shape.fingerprint(),
            Self::ChamferedHoledBox(shape) => shape.fingerprint(),
            Self::FilletedExtrude(shape) => shape.fingerprint(),
            Self::Filleted(shape) => shape.fingerprint(),
            Self::ProfiledBox(shape) => shape.fingerprint(),
            Self::ShellBox(shape) => shape.fingerprint(),
            Self::ShellPrism(shape) => shape.fingerprint(),
            Self::BooleanBox(shape) => shape.fingerprint(),
            Self::BoxSphereIntersection(shape) => shape.fingerprint(),
            Self::CylinderIntersection(shape) => shape.fingerprint(),
            Self::Compound(shape) => shape.fingerprint(),
            Self::Transformed(shape) => shape.fingerprint(),
            Self::Rotor(shape) => shape.fingerprint(),
            Self::CircularBlades(shape) => shape.fingerprint(),
            Self::Imported(shape) => shape.fingerprint(),
            Self::Brep(shape) => shape.fingerprint(),
        }
    }

    pub fn volume(&self) -> f64 {
        match self {
            Self::Box(shape) => shape.volume(),
            Self::BoxWithHoles(shape) => shape.volume(),
            Self::FeatureBox(shape) => shape.volume(),
            Self::Cylinder(shape) => shape.volume(),
            Self::CylinderWithHole(shape) => shape.volume(),
            Self::Sphere(shape) => shape.volume(),
            Self::Cone(shape) => shape.volume(),
            Self::Extrude(shape) => shape.volume(),
            Self::Revolve(shape) => shape.volume(),
            Self::Sweep(shape) => shape.volume(),
            Self::HelixSweep(shape) => shape.volume(),
            Self::ThreadedCylinder(shape) => shape.volume(),
            Self::Loft(shape) => shape.volume(),
            Self::ChamferedBox(shape) => shape.volume(),
            Self::ChamferedHoledBox(shape) => shape.volume(),
            Self::FilletedExtrude(shape) => shape.volume(),
            Self::Filleted(shape) => shape.volume(),
            Self::ProfiledBox(shape) => shape.volume(),
            Self::ShellBox(shape) => shape.volume(),
            Self::ShellPrism(shape) => shape.volume(),
            Self::BooleanBox(shape) => shape.volume(),
            Self::BoxSphereIntersection(shape) => shape.volume(),
            Self::CylinderIntersection(shape) => shape.volume(),
            Self::Compound(shape) => shape.volume(),
            Self::Transformed(shape) => shape.volume(),
            Self::Rotor(shape) => shape.volume(),
            Self::CircularBlades(shape) => shape.volume(),
            Self::Imported(shape) => shape.volume(),
            Self::Brep(shape) => shape.volume(),
        }
    }

    pub fn area(&self) -> f64 {
        match self {
            Self::Box(shape) => shape.area(),
            Self::BoxWithHoles(shape) => shape.area(),
            Self::FeatureBox(shape) => shape.area(),
            Self::Cylinder(shape) => shape.area(),
            Self::CylinderWithHole(shape) => shape.area(),
            Self::Sphere(shape) => shape.area(),
            Self::Cone(shape) => shape.area(),
            Self::Extrude(shape) => shape.area(),
            Self::Revolve(shape) => shape.area(),
            Self::Sweep(shape) => shape.area(),
            Self::HelixSweep(shape) => shape.area(),
            Self::ThreadedCylinder(shape) => shape.area(),
            Self::Loft(shape) => shape.area(),
            Self::ChamferedBox(shape) => shape.area(),
            Self::ChamferedHoledBox(shape) => shape.area(),
            Self::FilletedExtrude(shape) => shape.area(),
            Self::Filleted(shape) => shape.area(),
            Self::ProfiledBox(shape) => shape.area(),
            Self::ShellBox(shape) => shape.area(),
            Self::ShellPrism(shape) => shape.area(),
            Self::BooleanBox(shape) => shape.area(),
            Self::BoxSphereIntersection(shape) => shape.area(),
            Self::CylinderIntersection(shape) => shape.area(),
            Self::Compound(shape) => shape.area(),
            Self::Transformed(shape) => shape.area(),
            Self::Rotor(shape) => shape.area(),
            Self::CircularBlades(shape) => shape.area(),
            Self::Imported(shape) => shape.area(),
            Self::Brep(shape) => shape.area(),
        }
    }

    pub fn local_mass_properties(&self) -> MassProperties {
        match self {
            Self::Box(shape) => shape.mass_properties(),
            Self::BoxWithHoles(shape) => shape.mass_properties(),
            Self::FeatureBox(shape) => shape.mass_properties(),
            Self::Cylinder(shape) => shape.mass_properties(),
            Self::CylinderWithHole(shape) => shape.mass_properties(),
            Self::Sphere(shape) => shape.mass_properties(),
            Self::Cone(shape) => shape.mass_properties(),
            Self::Extrude(shape) => shape.mass_properties(),
            Self::Revolve(shape) => shape.mass_properties(),
            Self::Sweep(shape) => shape.mass_properties(),
            Self::HelixSweep(shape) => shape.mass_properties(),
            Self::ThreadedCylinder(shape) => shape.mass_properties(),
            Self::Loft(shape) => shape.mass_properties(),
            Self::ChamferedBox(shape) => shape.mass_properties(),
            Self::ChamferedHoledBox(shape) => shape.mass_properties(),
            Self::FilletedExtrude(shape) => shape.mass_properties(),
            Self::Filleted(shape) => shape.mass_properties(),
            Self::ProfiledBox(shape) => shape.mass_properties(),
            Self::ShellBox(shape) => shape.mass_properties(),
            Self::ShellPrism(shape) => shape.mass_properties(),
            Self::BooleanBox(shape) => shape.mass_properties(),
            Self::BoxSphereIntersection(shape) => shape.mass_properties(),
            Self::CylinderIntersection(shape) => shape.mass_properties(),
            Self::Compound(shape) => shape.mass_properties(),
            Self::Transformed(shape) => shape.mass_properties(),
            Self::Rotor(shape) => shape.mass_properties(),
            Self::CircularBlades(shape) => shape.mass_properties(),
            Self::Imported(shape) => shape.mass_properties(),
            Self::Brep(shape) => shape.mass_properties(),
        }
    }

    pub fn mass_properties(&self, rotation: Mat3) -> MassProperties {
        self.local_mass_properties().rotated(rotation)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        match self {
            Self::Box(shape) => shape.rotated_bounds(rotation),
            Self::BoxWithHoles(shape) => shape.rotated_bounds(rotation),
            Self::FeatureBox(shape) => shape.rotated_bounds(rotation),
            Self::Cylinder(shape) => shape.rotated_bounds(rotation),
            Self::CylinderWithHole(shape) => shape.rotated_bounds(rotation),
            Self::Sphere(shape) => shape.rotated_bounds(rotation),
            Self::Cone(shape) => shape.rotated_bounds(rotation),
            Self::Extrude(shape) => shape.rotated_bounds(rotation),
            Self::Revolve(shape) => shape.rotated_bounds(rotation),
            Self::Sweep(shape) => shape.rotated_bounds(rotation),
            Self::HelixSweep(shape) => shape.rotated_bounds(rotation),
            Self::ThreadedCylinder(shape) => shape.rotated_bounds(rotation),
            Self::Loft(shape) => shape.rotated_bounds(rotation),
            Self::ChamferedBox(shape) => shape.rotated_bounds(rotation),
            Self::ChamferedHoledBox(shape) => shape.rotated_bounds(rotation),
            Self::FilletedExtrude(shape) => shape.rotated_bounds(rotation),
            Self::Filleted(shape) => shape.rotated_bounds(rotation),
            Self::ProfiledBox(shape) => shape.rotated_bounds(rotation),
            Self::ShellBox(shape) => shape.rotated_bounds(rotation),
            Self::ShellPrism(shape) => shape.rotated_bounds(rotation),
            Self::BooleanBox(shape) => shape.rotated_bounds(rotation),
            Self::BoxSphereIntersection(shape) => shape.rotated_bounds(rotation),
            Self::CylinderIntersection(shape) => shape.rotated_bounds(rotation),
            Self::Compound(shape) => shape.rotated_bounds(rotation),
            Self::Transformed(shape) => shape.rotated_bounds(rotation),
            Self::Rotor(shape) => shape.rotated_bounds(rotation),
            Self::CircularBlades(shape) => shape.rotated_bounds(rotation),
            Self::Imported(shape) => shape.rotated_bounds(rotation),
            Self::Brep(shape) => shape.rotated_bounds(rotation),
        }
    }

    pub fn bounds(&self) -> Bounds {
        self.rotated_bounds(Mat3::IDENTITY)
    }

    pub fn face_count(&self) -> usize {
        match self {
            Self::Box(_) => 6,
            Self::BoxWithHoles(shape) => shape.face_count(),
            Self::FeatureBox(shape) => shape.face_count(),
            Self::Cylinder(_) => 3,
            Self::CylinderWithHole(shape) => shape.face_count(),
            Self::Sphere(_) => 1,
            Self::Cone(shape) => shape.face_count(),
            Self::Extrude(shape) => shape.face_count(),
            Self::Revolve(shape) => shape.face_count(),
            Self::Sweep(shape) => shape.face_count(),
            Self::HelixSweep(shape) => shape.face_count(),
            Self::ThreadedCylinder(shape) => shape.face_count(),
            Self::Loft(shape) => shape.face_count(),
            Self::ChamferedBox(shape) => shape.face_count(),
            Self::ChamferedHoledBox(shape) => shape.face_count(),
            Self::FilletedExtrude(shape) => shape.face_count(),
            Self::Filleted(shape) => shape.face_count(),
            Self::ProfiledBox(shape) => shape.face_count(),
            Self::ShellBox(shape) => shape.face_count(),
            Self::ShellPrism(shape) => shape.face_count(),
            Self::BooleanBox(shape) => shape.face_count(),
            Self::BoxSphereIntersection(shape) => shape.face_count(),
            Self::CylinderIntersection(shape) => shape.face_count(),
            Self::Compound(shape) => shape.face_count(),
            Self::Transformed(shape) => shape.face_count(),
            Self::Rotor(shape) => shape.face_count(),
            Self::CircularBlades(shape) => shape.face_count(),
            Self::Imported(shape) => shape.face_count(),
            Self::Brep(shape) => shape.face_count(),
        }
    }

    pub fn edge_count(&self) -> usize {
        match self {
            Self::Box(_) => 12,
            Self::BoxWithHoles(shape) => shape.edge_count(),
            Self::FeatureBox(shape) => shape.edge_count(),
            Self::Cylinder(_) => 2,
            Self::CylinderWithHole(shape) => shape.edge_count(),
            Self::Sphere(_) => 0,
            Self::Cone(shape) => shape.edge_count(),
            Self::Extrude(shape) => shape.edge_geometries().len(),
            Self::Revolve(shape) => shape.edge_geometries().len(),
            Self::Sweep(shape) => shape.edge_count(),
            Self::HelixSweep(shape) => shape.edge_count(),
            Self::ThreadedCylinder(shape) => shape.edge_count(),
            Self::Loft(shape) => shape.edge_count(),
            Self::ChamferedBox(shape) => shape.edge_count(),
            Self::ChamferedHoledBox(shape) => shape.edge_count(),
            Self::FilletedExtrude(shape) => shape.edge_count(),
            Self::Filleted(shape) => shape.edge_count(),
            Self::ProfiledBox(shape) => shape.edge_count(),
            Self::ShellBox(shape) => shape.edge_count(),
            Self::ShellPrism(shape) => shape.edge_count(),
            Self::BooleanBox(shape) => shape.edge_count(),
            Self::BoxSphereIntersection(shape) => shape.edge_count(),
            Self::CylinderIntersection(shape) => shape.edge_count(),
            Self::Compound(shape) => shape.edge_count(),
            Self::Transformed(shape) => shape.edge_count(),
            Self::Rotor(shape) => shape.edge_count(),
            Self::CircularBlades(shape) => shape.edge_count(),
            Self::Imported(shape) => shape.edge_count(),
            Self::Brep(shape) => shape.edge_count(),
        }
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        match self {
            Self::BoxWithHoles(shape) => shape.face_info(index),
            Self::CylinderWithHole(shape) => shape.face_info(index),
            Self::FeatureBox(shape) => shape.face_info(index),
            Self::Extrude(shape) => shape.face_info(index),
            Self::Revolve(shape) => shape.face_info(index),
            Self::Sweep(shape) => shape.face_info(index),
            Self::HelixSweep(shape) => shape.face_info(index),
            Self::ThreadedCylinder(shape) => shape.face_info(index),
            Self::Loft(shape) => shape.face_info(index),
            Self::ChamferedBox(shape) => shape.face_info(index),
            Self::ChamferedHoledBox(shape) => shape.face_info(index),
            Self::FilletedExtrude(shape) => shape.face_info(index),
            Self::Filleted(shape) => shape.face_info(index),
            Self::ProfiledBox(shape) => shape.face_info(index),
            Self::ShellBox(shape) => shape.face_info(index),
            Self::ShellPrism(shape) => shape.face_info(index),
            Self::BooleanBox(shape) => shape.face_info(index),
            Self::BoxSphereIntersection(shape) => shape.face_info(index),
            Self::CylinderIntersection(shape) => shape.face_info(index),
            Self::Compound(shape) => shape.face_info(index),
            Self::Transformed(shape) => shape.face_info(index),
            Self::Rotor(shape) => shape.face_info(index),
            Self::CircularBlades(shape) => shape.face_info(index),
            Self::Imported(shape) => shape.face_info(index),
            Self::Brep(shape) => shape.face_info(index),
            Self::Box(shape) => {
                let corners = shape.face_corners(index);
                let center = [
                    0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
                    0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
                    0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
                ];
                let area = shape.face_areas()[index];
                let perimeter = shape.face_perimeters()[index];
                FaceInfo {
                    surface_type: "PLANE",
                    type_code: SURFACE_PLANE,
                    area,
                    perimeter,
                    curved_perimeter: 0.0,
                    center,
                    normal: Some(BoxShape::face_normals()[index]),
                    radius: None,
                    bottom_radius: None,
                    top_radius: None,
                }
            }
            Self::Cylinder(shape) => {
                let r = shape.radius;
                let d = shape.axis.direction();
                let top = shape.top_center();
                let circle = 2.0 * PI * r;
                match index {
                    0 => FaceInfo {
                        surface_type: "CYLINDER",
                        type_code: SURFACE_CYLINDER,
                        area: 2.0 * PI * r * shape.height,
                        perimeter: 2.0 * circle,
                        curved_perimeter: 2.0 * circle,
                        center: add(shape.base, scale(d, shape.height * 0.5)),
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
                        center: top,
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
                        center: shape.base,
                        normal: Some(scale(d, -1.0)),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                }
            }
            Self::Sphere(shape) => {
                let r = shape.radius;
                FaceInfo {
                    surface_type: "SPHERE",
                    type_code: SURFACE_SPHERE,
                    area: 4.0 * PI * r * r,
                    perimeter: 0.0,
                    curved_perimeter: 0.0,
                    center: shape.center,
                    normal: None,
                    radius: Some(r),
                    bottom_radius: None,
                    top_radius: None,
                }
            }
            Self::Cone(shape) => {
                let (r0, r1) = (shape.bottom_radius, shape.top_radius);
                let d = shape.axis.direction();
                if index == 0 {
                    let bottom_circle = if r0 > 0.0 { 2.0 * PI * r0 } else { 0.0 };
                    let top_circle = if r1 > 0.0 { 2.0 * PI * r1 } else { 0.0 };
                    let perimeter = bottom_circle + top_circle;
                    FaceInfo {
                        surface_type: "CONE",
                        type_code: SURFACE_CONE,
                        area: shape.side_area(),
                        perimeter,
                        curved_perimeter: perimeter,
                        center: shape.side_centroid(),
                        normal: None,
                        radius: None,
                        bottom_radius: Some(r0),
                        top_radius: Some(r1),
                    }
                } else if shape.top_face() == Some(index) {
                    let circle = 2.0 * PI * r1;
                    FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: PI * r1 * r1,
                        perimeter: circle,
                        curved_perimeter: circle,
                        center: shape.top_center(),
                        normal: Some(d),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    }
                } else {
                    let circle = 2.0 * PI * r0;
                    FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: PI * r0 * r0,
                        perimeter: circle,
                        curved_perimeter: circle,
                        center: shape.base,
                        normal: Some(scale(d, -1.0)),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    }
                }
            }
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        match self {
            Self::BoxWithHoles(shape) => shape.edge_info(index),
            Self::CylinderWithHole(shape) => shape.edge_info(index),
            Self::FeatureBox(shape) => shape.edge_info(index),
            Self::Extrude(shape) => shape.edge_info(index),
            Self::Revolve(shape) => shape.edge_info(index),
            Self::Sweep(shape) => shape.edge_info(index),
            Self::HelixSweep(shape) => shape.edge_info(index),
            Self::ThreadedCylinder(shape) => shape.edge_info(index),
            Self::Loft(shape) => shape.edge_info(index),
            Self::ChamferedBox(shape) => shape.edge_info(index),
            Self::ChamferedHoledBox(shape) => shape.edge_info(index),
            Self::FilletedExtrude(shape) => shape.edge_info(index),
            Self::Filleted(shape) => shape.edge_info(index),
            Self::ProfiledBox(shape) => shape.edge_info(index),
            Self::ShellBox(shape) => shape.edge_info(index),
            Self::ShellPrism(shape) => shape.edge_info(index),
            Self::BooleanBox(shape) => shape.edge_info(index),
            Self::BoxSphereIntersection(shape) => shape.edge_info(index),
            Self::CylinderIntersection(_) => EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: 0.0,
                center: [0.0; 3],
                radius: None,
            },
            Self::Compound(shape) => shape.edge_info(index),
            Self::Transformed(shape) => shape.edge_info(index),
            Self::Rotor(shape) => shape.edge_info(index),
            Self::CircularBlades(shape) => shape.edge_info(index),
            Self::Imported(shape) => shape.edge_info(index),
            Self::Brep(shape) => shape.edge_info(index),
            Self::Box(shape) => {
                let (a, b) = shape.edge_endpoints(index);
                EdgeInfo {
                    curve_type: "LINE",
                    type_code: CURVE_LINE,
                    length: distance(a, b),
                    center: scale(add(a, b), 0.5),
                    radius: None,
                }
            }
            Self::Cylinder(shape) => {
                let center = if index == 0 {
                    shape.base
                } else {
                    shape.top_center()
                };
                EdgeInfo {
                    curve_type: "CIRCLE",
                    type_code: CURVE_CIRCLE,
                    length: 2.0 * PI * shape.radius,
                    center,
                    radius: Some(shape.radius),
                }
            }
            Self::Sphere(_) => EdgeInfo {
                curve_type: "LINE",
                type_code: CURVE_LINE,
                length: 0.0,
                center: [0.0; 3],
                radius: None,
            },
            Self::Cone(shape) => {
                if shape.bottom_edge() == Some(index) {
                    EdgeInfo {
                        curve_type: "CIRCLE",
                        type_code: CURVE_CIRCLE,
                        length: 2.0 * PI * shape.bottom_radius,
                        center: shape.base,
                        radius: Some(shape.bottom_radius),
                    }
                } else {
                    EdgeInfo {
                        curve_type: "CIRCLE",
                        type_code: CURVE_CIRCLE,
                        length: 2.0 * PI * shape.top_radius,
                        center: shape.top_center(),
                        radius: Some(shape.top_radius),
                    }
                }
            }
        }
    }

    pub fn face_infos(&self) -> Vec<FaceInfo> {
        (0..self.face_count())
            .map(|index| self.face_info(index))
            .collect()
    }

    pub fn face_areas(&self) -> Vec<f64> {
        (0..self.face_count())
            .map(|index| self.face_info(index).area)
            .collect()
    }

    pub fn face_perimeters(&self) -> Vec<f64> {
        (0..self.face_count())
            .map(|index| self.face_info(index).perimeter)
            .collect()
    }

    pub fn face_curved_perimeters(&self) -> Vec<f64> {
        (0..self.face_count())
            .map(|index| self.face_info(index).curved_perimeter)
            .collect()
    }

    pub fn face_types(&self) -> Vec<u32> {
        (0..self.face_count())
            .map(|index| self.face_info(index).type_code)
            .collect()
    }

    pub fn edge_types(&self) -> Vec<u32> {
        (0..self.edge_count())
            .map(|index| self.edge_info(index).type_code)
            .collect()
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        match self {
            Self::BoxWithHoles(shape) => shape.face_rotated_bounds(index, rotation),
            Self::CylinderWithHole(shape) => shape.face_rotated_bounds(index, rotation),
            Self::FeatureBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Extrude(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Revolve(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Sweep(shape) => shape.face_rotated_bounds(index, rotation),
            Self::HelixSweep(shape) => shape.face_rotated_bounds(index, rotation),
            Self::ThreadedCylinder(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Loft(shape) => shape.face_rotated_bounds(index, rotation),
            Self::ChamferedBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::ChamferedHoledBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::FilletedExtrude(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Filleted(shape) => filleted_face_rotated_bounds(shape, index, rotation),
            Self::ProfiledBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::ShellBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::ShellPrism(shape) => shape.face_rotated_bounds(index, rotation),
            Self::BooleanBox(shape) => shape.face_rotated_bounds(index, rotation),
            Self::BoxSphereIntersection(shape) => shape.face_rotated_bounds(index, rotation),
            Self::CylinderIntersection(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Compound(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Transformed(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Rotor(shape) => shape.face_rotated_bounds(index, rotation),
            Self::CircularBlades(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Imported(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Brep(shape) => shape.face_rotated_bounds(index, rotation),
            Self::Box(shape) => Bounds::from_points(
                shape
                    .face_corners(index)
                    .into_iter()
                    .map(|point| rotation.mul_vec(point)),
            ),
            Self::Cylinder(shape) => {
                let d = shape.axis.direction();
                match index {
                    0 => shape.rotated_bounds(rotation),
                    1 => disk_bounds(shape.top_center(), d, shape.radius, rotation),
                    _ => disk_bounds(shape.base, scale(d, -1.0), shape.radius, rotation),
                }
            }
            Self::Sphere(shape) => shape.rotated_bounds(rotation),
            Self::Cone(shape) => {
                let d = shape.axis.direction();
                if index == 0 {
                    shape.rotated_bounds(rotation)
                } else if shape.top_face() == Some(index) {
                    disk_bounds(shape.top_center(), d, shape.top_radius, rotation)
                } else {
                    disk_bounds(shape.base, scale(d, -1.0), shape.bottom_radius, rotation)
                }
            }
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        match self {
            Self::BoxWithHoles(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::CylinderWithHole(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::FeatureBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Extrude(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Revolve(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Sweep(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::HelixSweep(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::ThreadedCylinder(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Loft(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::ChamferedBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::ChamferedHoledBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::FilletedExtrude(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Filleted(shape) => filleted_edge_rotated_bounds(shape, index, rotation),
            Self::ProfiledBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::ShellBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::ShellPrism(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::BooleanBox(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::BoxSphereIntersection(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::CylinderIntersection(shape) => shape.rotated_bounds(rotation),
            Self::Compound(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Transformed(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Rotor(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::CircularBlades(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Imported(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Brep(shape) => shape.edge_rotated_bounds(index, rotation),
            Self::Box(shape) => {
                let (a, b) = shape.edge_endpoints(index);
                Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
            }
            Self::Cylinder(shape) => {
                let center = if index == 0 {
                    shape.base
                } else {
                    shape.top_center()
                };
                disk_bounds(center, shape.axis.direction(), shape.radius, rotation)
            }
            Self::Sphere(_) => Bounds::from_min_max([0.0; 3], [0.0; 3]),
            Self::Cone(shape) => {
                if shape.bottom_edge() == Some(index) {
                    disk_bounds(
                        shape.base,
                        shape.axis.direction(),
                        shape.bottom_radius,
                        rotation,
                    )
                } else {
                    disk_bounds(
                        shape.top_center(),
                        shape.axis.direction(),
                        shape.top_radius,
                        rotation,
                    )
                }
            }
        }
    }

    /// Circle edge geometry `(center, radius, axis)` for curved edges.
    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self {
            Self::BoxWithHoles(shape) => shape.edge_circle(index),
            Self::CylinderWithHole(shape) => shape.edge_circle(index),
            Self::FeatureBox(shape) => shape.edge_circle(index),
            Self::ChamferedHoledBox(shape) => shape.edge_circle(index),
            Self::ChamferedBox(shape) => shape.edge_circle(index),
            Self::FilletedExtrude(shape) => shape.edge_circle(index),
            Self::Filleted(shape) => shape.edge_circle(index),
            Self::ProfiledBox(shape) => shape.edge_circle(index),
            Self::Compound(shape) => shape.edge_circle(index),
            Self::Transformed(shape) => shape.edge_circle(index),
            Self::Rotor(shape) => shape.edge_circle(index),
            Self::CircularBlades(shape) => shape.edge_circle(index),
            Self::Imported(_) => None,
            Self::Brep(shape) => shape.edge_circle(index),
            Self::BooleanBox(_) | Self::ShellBox(_) | Self::CylinderIntersection(_) => None,
            Self::BoxSphereIntersection(shape) => shape.edge_circle(index),
            Self::ShellPrism(shape) => shape.edge_circle(index),
            Self::Extrude(shape) => {
                let (_, _, d) = shape.frame();
                match shape.edge_geometries().get(index)? {
                    EdgeGeometry3D::Arc { center, radius, .. } => {
                        let axis = Axis::parse(principal_axis_name(d)).unwrap_or(Axis::Z);
                        Some((*center, *radius, axis))
                    }
                    EdgeGeometry3D::Line { .. } => None,
                }
            }
            Self::Revolve(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Arc { center, radius, .. } => Some((*center, *radius, shape.axis)),
                EdgeGeometry3D::Line { .. } => None,
            },
            Self::Sweep(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Arc { center, radius, .. } => {
                    let axis = shape.edge_circle_axis(index)?;
                    Some((*center, *radius, axis))
                }
                EdgeGeometry3D::Line { .. } => None,
            },
            Self::HelixSweep(_) => None,
            Self::ThreadedCylinder(shape) => shape.edge_circle(index),
            Self::Loft(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Arc { center, radius, .. } => {
                    let d = shape.axis;
                    let axis = if d[2].abs() >= d[0].abs() && d[2].abs() >= d[1].abs() {
                        if d[2] >= 0.0 { Axis::Z } else { Axis::NegZ }
                    } else if d[1].abs() >= d[0].abs() {
                        if d[1] >= 0.0 { Axis::Y } else { Axis::NegY }
                    } else if d[0] >= 0.0 {
                        Axis::X
                    } else {
                        Axis::NegX
                    };
                    Some((*center, *radius, axis))
                }
                EdgeGeometry3D::Line { .. } => None,
            },
            Self::Box(_) | Self::Sphere(_) => None,
            Self::Cylinder(shape) => Some((
                if index == 0 {
                    shape.base
                } else {
                    shape.top_center()
                },
                shape.radius,
                shape.axis,
            )),
            Self::Cone(shape) => {
                if shape.bottom_edge() == Some(index) {
                    Some((shape.base, shape.bottom_radius, shape.axis))
                } else if shape.top_edge() == Some(index) {
                    Some((shape.top_center(), shape.top_radius, shape.axis))
                } else {
                    None
                }
            }
        }
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self {
            Self::Box(shape) => Some(shape.edge_endpoints(index)),
            Self::BoxWithHoles(shape) => shape.edge_line(index),
            Self::CylinderWithHole(_) => None,
            Self::FeatureBox(shape) => shape.edge_line(index),
            Self::ChamferedHoledBox(shape) => shape.edge_line(index),
            Self::ChamferedBox(shape) => shape.edge_line(index),
            Self::FilletedExtrude(shape) => shape.edge_line(index),
            Self::Filleted(shape) => shape.edge_line(index),
            Self::ProfiledBox(shape) => shape.edge_line(index),
            Self::BooleanBox(shape) => shape.edge_line(index),
            Self::BoxSphereIntersection(_) | Self::CylinderIntersection(_) => None,
            Self::ShellBox(shape) => shape.edge_line(index),
            Self::ShellPrism(shape) => shape.edge_line(index),
            Self::Compound(shape) => shape.edge_line(index),
            Self::Transformed(shape) => shape.edge_line(index),
            Self::Rotor(shape) => shape.edge_line(index),
            Self::CircularBlades(shape) => shape.edge_line(index),
            Self::Imported(shape) => shape.edge_line(index),
            Self::Brep(shape) => shape.edge_line(index),
            Self::Extrude(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
                EdgeGeometry3D::Arc { .. } => None,
            },
            Self::Revolve(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
                EdgeGeometry3D::Arc { .. } => None,
            },
            Self::Sweep(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
                EdgeGeometry3D::Arc { .. } => None,
            },
            Self::HelixSweep(_) | Self::ThreadedCylinder(_) => None,
            Self::Loft(shape) => match shape.edge_geometries().get(index)? {
                EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
                EdgeGeometry3D::Arc { .. } => None,
            },
            _ => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        match self {
            Self::CylinderWithHole(shape) => shape.extrude_shape().edge_geometries().get(index).cloned(),
            Self::Extrude(shape) => shape.edge_geometries().get(index).cloned(),
            Self::Revolve(shape) => shape.edge_geometries().get(index).cloned(),
            Self::Sweep(shape) => shape.edge_geometries().get(index).cloned(),
            Self::HelixSweep(shape) => shape.edge_geometries().get(index).cloned(),
            Self::Loft(shape) => shape.edge_geometries().get(index).cloned(),
            Self::ChamferedBox(shape) => shape.edge_geometry(index),
            Self::FilletedExtrude(shape) => shape.edge_geometry(index),
            Self::Filleted(shape) => shape.edge_geometry(index),
            Self::ProfiledBox(shape) => shape.edge_geometry(index),
            Self::ShellPrism(shape) => shape.edge_geometry(index),
            Self::Compound(shape) => shape.edge_geometry(index),
            Self::Transformed(shape) => shape.edge_geometry(index),
            Self::Rotor(shape) => shape.edge_geometry(index),
            Self::CircularBlades(shape) => shape.edge_geometry(index),
            Self::Imported(_) => None,
            Self::Brep(shape) => shape.edge_geometry(index),
            _ => None,
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        match self {
            Self::Extrude(shape) => shape.supports_local(direction),
            Self::Sweep(shape) => shape.support_local(direction),
            Self::HelixSweep(shape) => shape.support_local(direction),
            Self::ThreadedCylinder(shape) => shape.support_local(direction),
            Self::Loft(shape) => shape.support_local(direction),
            Self::FeatureBox(shape) => shape.support_local(direction),
            Self::ChamferedBox(shape) => shape.support_local(direction),
            Self::ChamferedHoledBox(shape) => shape.support_local(direction),
            Self::FilletedExtrude(shape) => shape.support_local(direction),
            Self::Filleted(shape) => shape.support_local(direction),
            Self::ProfiledBox(shape) => shape.support_local(direction),
            Self::BooleanBox(shape) => shape.support_local(direction),
            Self::BoxSphereIntersection(shape) => shape.support_local(direction),
            Self::CylinderIntersection(shape) => shape.support_local(direction),
            Self::ShellBox(shape) => shape.support_local(direction),
            Self::ShellPrism(shape) => shape.support_local(direction),
            Self::Compound(shape) => shape.support_local(direction),
            Self::Transformed(shape) => shape.support_local(direction),
            Self::Rotor(shape) => shape.support_local(direction),
            Self::CircularBlades(shape) => shape.support_local(direction),
            Self::Imported(shape) => shape.support_local(direction),
            Self::Brep(shape) => shape.support_local(direction),
            Self::Revolve(shape) => {
                let length = dot(direction, direction).sqrt();
                if length <= 0.0 {
                    shape.at
                } else {
                    let axial = dot(direction, shape.axial());
                    let radial_part = sub(direction, scale(shape.axial(), axial));
                    let radial_scale = dot(radial_part, radial_part).sqrt();
                    let direction2 = [radial_scale, axial];
                    let mut best_point = [0.0; 2];
                    let mut best_value = f64::NEG_INFINITY;
                    for (loop_value, _) in shape.profile.loops() {
                        for segment in &loop_value.segments {
                            let value = segment.support(direction2);
                            if value > best_value {
                                best_value = value;
                                best_point = segment.start();
                            }
                        }
                    }
                    let radial_dir = if radial_scale > 0.0 {
                        scale(radial_part, 1.0 / radial_scale)
                    } else {
                        shape.radial()
                    };
                    add(
                        shape.at,
                        add(
                            scale(radial_dir, best_point[0]),
                            scale(shape.axial(), best_point[1]),
                        ),
                    )
                }
            }
            Self::CylinderWithHole(shape) => {
                let axis = shape.cylinder.axis.direction();
                let end = if dot(direction, axis) >= 0.0 {
                    shape.cylinder.top_center()
                } else {
                    shape.cylinder.base
                };
                let radial = sub(direction, scale(axis, dot(direction, axis)));
                let length = dot(radial, radial).sqrt();
                if length > 0.0 {
                    add(end, scale(radial, shape.cylinder.radius / length))
                } else {
                    end
                }
            }
            _ => self.bounds().max,
        }
    }

    /// Named face roles: `(key, face_index)`. Unqualified `top`/`bottom`
    /// roles are hoisted to the additive primitive, matching the reference
    /// worker's feature map.
    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let feature = self.feature_id();
        let mut roles = Vec::new();
        match self {
            Self::BoxWithHoles(shape) => return shape.feature_roles(),
            Self::CylinderWithHole(shape) => return shape.feature_roles(),
            Self::FeatureBox(shape) => return shape.feature_roles(),
            Self::Box(_) => {
                for (role, face) in [
                    ("x_min", 0usize),
                    ("x_max", 1),
                    ("y_min", 2),
                    ("y_max", 3),
                    ("bottom", 4),
                    ("top", 5),
                ] {
                    roles.push((format!("{feature}/{role}"), face));
                }
                roles.push(("bottom".to_owned(), 4));
                roles.push(("top".to_owned(), 5));
            }
            Self::Cylinder(_) => {
                roles.push((format!("{feature}/side"), 0));
                roles.push((format!("{feature}/top"), 1));
                roles.push((format!("{feature}/bottom"), 2));
                roles.push(("top".to_owned(), 1));
                roles.push(("bottom".to_owned(), 2));
            }
            Self::Sphere(_) => {
                roles.push((format!("{feature}/surface"), 0));
            }
            Self::Cone(shape) => {
                roles.push((format!("{feature}/side"), 0));
                if let Some(face) = shape.top_face() {
                    roles.push((format!("{feature}/top"), face));
                    roles.push(("top".to_owned(), face));
                }
                if let Some(face) = shape.bottom_face() {
                    roles.push((format!("{feature}/bottom"), face));
                    roles.push(("bottom".to_owned(), face));
                }
            }
            Self::Extrude(shape) => return shape.feature_roles(),
            Self::Revolve(shape) => return shape.feature_roles(),
            Self::Sweep(shape) => return shape.feature_roles(),
            Self::HelixSweep(shape) => return shape.feature_roles(),
            Self::ThreadedCylinder(shape) => return shape.feature_roles(),
            Self::Loft(shape) => return shape.feature_roles(),
            Self::ChamferedBox(shape) => return shape.feature_roles(),
            Self::ChamferedHoledBox(shape) => return shape.feature_roles(),
            Self::FilletedExtrude(shape) => return shape.feature_roles(),
            Self::Filleted(shape) => return shape.feature_roles(),
            Self::ProfiledBox(shape) => return shape.feature_roles(),
            Self::ShellBox(shape) => return shape.feature_roles(),
            Self::ShellPrism(shape) => return shape.feature_roles(),
            Self::BooleanBox(shape) => return shape.feature_roles(),
            Self::BoxSphereIntersection(shape) => return shape.feature_roles(),
            Self::CylinderIntersection(shape) => return shape.feature_roles(),
            Self::Compound(shape) => return shape.feature_roles(),
            Self::Transformed(shape) => return shape.feature_roles(),
            Self::Rotor(shape) => return shape.feature_roles(),
            Self::CircularBlades(shape) => return shape.feature_roles(),
            Self::Brep(shape) => return shape.feature_roles(),
            Self::Imported(shape) => {
                if shape.face_count() > 0 {
                    roles.push((format!("{}/body", shape.feature_id), 0));
                }
                return roles;
            }
        }
        roles
    }
}

fn filleted_face_rotated_bounds(
    shape: &FilletedShape,
    index: usize,
    rotation: Mat3,
) -> Bounds {
    let wrapped = Shape::Filleted(Box::new(shape.clone()));
    let data = build_mesh_data(&wrapped, rotation, crate::DEFAULT_DEFLECTION);
    if index >= data.triangles_per_face.len() {
        return Bounds::from_min_max([0.0; 3], [0.0; 3]);
    }
    let start: usize = data.triangles_per_face[..index]
        .iter()
        .map(|count| *count as usize)
        .sum();
    let count = data.triangles_per_face[index] as usize;
    let mut points = Vec::new();
    for triangle in start..start + count {
        for corner in 0..3 {
            let vertex = data.triangles[triangle * 3 + corner] as usize;
            points.push([
                data.vertices[vertex * 3] as f64,
                data.vertices[vertex * 3 + 1] as f64,
                data.vertices[vertex * 3 + 2] as f64,
            ]);
        }
    }
    Bounds::from_points(points)
}

fn filleted_edge_rotated_bounds(
    shape: &FilletedShape,
    index: usize,
    rotation: Mat3,
) -> Bounds {
    let wrapped = Shape::Filleted(Box::new(shape.clone()));
    let data = build_mesh_data(&wrapped, rotation, crate::DEFAULT_DEFLECTION);
    if index >= data.segments_per_edge.len() {
        return Bounds::from_min_max([0.0; 3], [0.0; 3]);
    }
    let start: usize = data.segments_per_edge[..index]
        .iter()
        .map(|count| *count as usize)
        .sum();
    let count = data.segments_per_edge[index] as usize;
    let mut points = Vec::new();
    for segment in start..start + count {
        for corner in 0..2 {
            let offset = (segment * 2 + corner) * 3;
            points.push([
                data.edges[offset] as f64,
                data.edges[offset + 1] as f64,
                data.edges[offset + 2] as f64,
            ]);
        }
    }
    Bounds::from_points(points)
}

fn principal_axis_name(direction: [f64; 3]) -> &'static str {
    let axes = [(0usize, "x", "-x"), (1, "y", "-y"), (2, "z", "-z")];
    let mut best = (0usize, 0.0);
    for index in 0..3 {
        if direction[index].abs() > best.1 {
            best = (index, direction[index].abs());
        }
    }
    let (_, positive, negative_name) = axes[best.0];
    if direction[best.0] >= 0.0 {
        positive
    } else {
        negative_name
    }
}
