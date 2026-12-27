//! Analytic primitive geometry, rigid placements, mass properties and shared
//! math for the candidate kernel.
use crate::{DEFAULT_DEFLECTION, FINGERPRINT_FORMAT, MESH_FORMAT, PRODUCER};
use cadpad_kernel::{Aabb3, Point3};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Linear tolerance used for geometric comparisons in this crate.
pub const TOL_MM: f64 = cadpad_kernel::LINEAR_TOLERANCE_MM;

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn sha256_hex_str(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

/// Display cache policy digest matching the worker protocol contract.
pub fn display_policy_for(deflection: f64) -> String {
    let policy = format!(
        "producer={PRODUCER};kernel={PRODUCER};fingerprint_format={FINGERPRINT_FORMAT};mesh_format={MESH_FORMAT};deflection_mm={deflection}"
    );
    sha256_hex_str(&policy)
}

/// Row-major 3x3 matrix. Vectors are treated as columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat3(pub [[f64; 3]; 3]);

impl Mat3 {
    pub const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    /// X, then Y, then Z rotation, matching the OCCT worker's `z * y * x`.
    pub fn from_euler_degrees(degrees: [f64; 3]) -> Self {
        let sin_cos = |degrees: f64| {
            let radians = degrees.to_radians();
            let (mut sin, mut cos) = radians.sin_cos();
            // Snap exact quarter-turn trigonometry so axis-aligned rotations
            // produce exact AABB extents and normals.
            if sin.abs() < 1.0e-12 {
                sin = 0.0;
            }
            if cos.abs() < 1.0e-12 {
                cos = 0.0;
            }
            (sin, cos)
        };
        let (sx, cx) = sin_cos(degrees[0]);
        let (sy, cy) = sin_cos(degrees[1]);
        let (sz, cz) = sin_cos(degrees[2]);
        let rx = Self([[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]]);
        let ry = Self([[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]]);
        let rz = Self([[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]]);
        rz.mul(ry).mul(rx)
    }

    pub fn reflection(axis: &str) -> Option<Self> {
        match axis {
            "x" => Some(Self([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])),
            "y" => Some(Self([[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]])),
            "z" => Some(Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]])),
            _ => None,
        }
    }

    pub fn mul(self, other: Self) -> Self {
        let mut out = [[0.0; 3]; 3];
        for row in 0..3 {
            for col in 0..3 {
                out[row][col] = (0..3).map(|k| self.0[row][k] * other.0[k][col]).sum();
            }
        }
        Self(out)
    }

    pub fn transpose(self) -> Self {
        let m = self.0;
        Self([
            [m[0][0], m[1][0], m[2][0]],
            [m[0][1], m[1][1], m[2][1]],
            [m[0][2], m[1][2], m[2][2]],
        ])
    }

    pub fn mul_vec(self, v: [f64; 3]) -> [f64; 3] {
        [
            self.0[0][0] * v[0] + self.0[0][1] * v[1] + self.0[0][2] * v[2],
            self.0[1][0] * v[0] + self.0[1][1] * v[1] + self.0[1][2] * v[2],
            self.0[2][0] * v[0] + self.0[2][1] * v[1] + self.0[2][2] * v[2],
        ]
    }

    pub fn det(self) -> f64 {
        let m = self.0;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }
}

/// Full world placement: `p' = R p + t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub rotation: Mat3,
    pub translation: [f64; 3],
}

impl Pose {
    pub const IDENTITY: Self = Self {
        rotation: Mat3::IDENTITY,
        translation: [0.0, 0.0, 0.0],
    };

    /// `self * other`: apply `other` first, then `self`.
    pub fn compose(self, other: Self) -> Self {
        let rotated_t = self.rotation.mul_vec(other.translation);
        Self {
            rotation: self.rotation.mul(other.rotation),
            translation: [
                rotated_t[0] + self.translation[0],
                rotated_t[1] + self.translation[1],
                rotated_t[2] + self.translation[2],
            ],
        }
    }

    pub fn point(self, p: [f64; 3]) -> [f64; 3] {
        let r = self.rotation.mul_vec(p);
        [
            r[0] + self.translation[0],
            r[1] + self.translation[1],
            r[2] + self.translation[2],
        ]
    }
}

pub fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length <= 0.0 || !length.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    [v[0] / length, v[1] / length, v[2] / length]
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn scale(a: [f64; 3], factor: f64) -> [f64; 3] {
    [a[0] * factor, a[1] * factor, a[2] * factor]
}

pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Exact integral mass properties with unit density (volume moments in mm^5).
/// `centroid` is in part-local coordinates and `inertia` is the symmetric
/// centroidal inertia tensor (`Ixx = integral(y^2 + z^2) dV`, off-diagonals
/// `-integral(x*y) dV`, etc.).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MassProperties {
    pub volume: f64,
    pub area: f64,
    pub centroid: [f64; 3],
    pub inertia: [[f64; 3]; 3],
}

impl MassProperties {
    /// Apply an orthonormal placement rotation to the centroid and inertia
    /// tensor (`I' = R I R^T`).
    pub fn rotated(&self, rotation: Mat3) -> Self {
        let centroid = rotation.mul_vec(self.centroid);
        let mut rotated = [[0.0; 3]; 3];
        for row in 0..3 {
            for col in 0..3 {
                let mut value = 0.0;
                for i in 0..3 {
                    for j in 0..3 {
                        value += rotation.0[row][i] * self.inertia[i][j] * rotation.0[col][j];
                    }
                }
                rotated[row][col] = value;
            }
        }
        Self {
            volume: self.volume,
            area: self.area,
            centroid,
            inertia: rotated,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
}

impl Bounds {
    pub fn from_points<I: IntoIterator<Item = [f64; 3]>>(points: I) -> Self {
        let mut aabb = Aabb3::empty();
        for point in points {
            aabb.include_point(Point3::new(point[0], point[1], point[2]));
        }
        if aabb.is_empty() {
            return Self {
                min: [0.0; 3],
                max: [0.0; 3],
                size: [0.0; 3],
            };
        }
        let min = [aabb.min.x, aabb.min.y, aabb.min.z];
        let max = [aabb.max.x, aabb.max.y, aabb.max.z];
        Self {
            min,
            max,
            size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
        }
    }

    pub fn from_min_max(min: [f64; 3], max: [f64; 3]) -> Self {
        Self {
            min,
            max,
            size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
        }
    }

    pub fn translated(&self, offset: [f64; 3]) -> Self {
        Self::from_min_max(
            [
                self.min[0] + offset[0],
                self.min[1] + offset[1],
                self.min[2] + offset[2],
            ],
            [
                self.max[0] + offset[0],
                self.max[1] + offset[1],
                self.max[2] + offset[2],
            ],
        )
    }

    pub fn json(&self) -> Value {
        json!({"min": self.min, "max": self.max, "size": self.size})
    }
}

/// One additive box primitive in part-local coordinates.
#[derive(Clone, Debug)]
pub struct BoxShape {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub feature_id: String,
}

impl BoxShape {
    pub fn size(&self) -> [f64; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    pub fn volume(&self) -> f64 {
        let s = self.size();
        s[0] * s[1] * s[2]
    }

    pub fn area(&self) -> f64 {
        let [x, y, z] = self.size();
        2.0 * (x * y + x * z + y * z)
    }

    pub fn corners(&self) -> [[f64; 3]; 8] {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        [
            [x0, y0, z0],
            [x1, y0, z0],
            [x0, y1, z0],
            [x1, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x0, y1, z1],
            [x1, y1, z1],
        ]
    }

    /// Stable canonical digest of part-local box geometry; pose is excluded.
    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "box",
            "min": self.min,
            "max": self.max,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    /// Outward normal of a part-local face in index order:
    /// x_min, x_max, y_min, y_max, z_min, z_max.
    pub fn face_normals() -> [[f64; 3]; 6] {
        [
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
        ]
    }

    pub fn face_areas(&self) -> [f64; 6] {
        let [x, y, z] = self.size();
        [y * z, y * z, x * z, x * z, x * y, x * y]
    }

    pub fn face_perimeters(&self) -> [f64; 6] {
        let [x, y, z] = self.size();
        let px = 2.0 * (y + z);
        let py = 2.0 * (x + z);
        let pz = 2.0 * (x + y);
        [px, px, py, py, pz, pz]
    }

    /// Part-local corners of face `index` in counter-clockwise order viewed
    /// from outside (cross product equals the outward normal).
    pub fn face_corners(&self, index: usize) -> [[f64; 3]; 4] {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        let cx = 0.5 * (x0 + x1);
        let cy = 0.5 * (y0 + y1);
        let cz = 0.5 * (z0 + z1);
        let (center, u, v, hu, hv) = match index {
            0 => (
                [x0, cy, cz],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                0.5 * (z1 - z0),
                0.5 * (y1 - y0),
            ),
            1 => (
                [x1, cy, cz],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                0.5 * (y1 - y0),
                0.5 * (z1 - z0),
            ),
            2 => (
                [cx, y0, cz],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                0.5 * (x1 - x0),
                0.5 * (z1 - z0),
            ),
            3 => (
                [cx, y1, cz],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                0.5 * (z1 - z0),
                0.5 * (x1 - x0),
            ),
            4 => (
                [cx, cy, z0],
                [0.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
                0.5 * (y1 - y0),
                0.5 * (x1 - x0),
            ),
            _ => (
                [cx, cy, z1],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                0.5 * (x1 - x0),
                0.5 * (y1 - y0),
            ),
        };
        let corner = |su: f64, sv: f64| {
            [
                center[0] + u[0] * hu * su + v[0] * hv * sv,
                center[1] + u[1] * hu * su + v[1] * hv * sv,
                center[2] + u[2] * hu * su + v[2] * hv * sv,
            ]
        };
        [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ]
    }

    /// Part-local endpoints of edge `index` (0..12).
    pub fn edge_endpoints(&self, index: usize) -> ([f64; 3], [f64; 3]) {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        match index {
            0 => ([x0, y0, z0], [x1, y0, z0]),
            1 => ([x0, y1, z0], [x1, y1, z0]),
            2 => ([x0, y0, z1], [x1, y0, z1]),
            3 => ([x0, y1, z1], [x1, y1, z1]),
            4 => ([x0, y0, z0], [x0, y1, z0]),
            5 => ([x1, y0, z0], [x1, y1, z0]),
            6 => ([x0, y0, z1], [x0, y1, z1]),
            7 => ([x1, y0, z1], [x1, y1, z1]),
            8 => ([x0, y0, z0], [x0, y0, z1]),
            9 => ([x1, y0, z0], [x1, y0, z1]),
            10 => ([x0, y1, z0], [x0, y1, z1]),
            11 => ([x1, y1, z0], [x1, y1, z1]),
            _ => ([x0, y0, z0], [x0, y1, z0]),
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        Bounds::from_points(
            self.corners()
                .into_iter()
                .map(|corner| rotation.mul_vec(corner)),
        )
    }
}

pub struct MeshData {
    pub vertices: Vec<f32>,
    pub normals: Vec<f32>,
    pub triangles: Vec<u32>,
    pub triangles_per_face: Vec<u32>,
    pub face_types: Vec<u32>,
    pub edges: Vec<f32>,
    pub segments_per_edge: Vec<u32>,
    pub edge_types: Vec<u32>,
}

pub type BoxMeshData = MeshData;

pub use crate::features::{FeatureBoxKind, FeatureBoxShape};
pub use crate::mesh::{build_mesh_data, export_triangles, world_triangles};
pub use crate::primitives::{
    Axis, ConeShape, CylinderShape, CylinderWithHoleShape, EdgeInfo, FaceInfo, HoleSpec,
    HoledBoxShape, Shape, SphereShape, box_mass_properties, cone_mass_properties,
    cylinder_mass_properties, point_on_circle, sphere_mass_properties,
};

/// Binary STL bytes (80-byte header, triangle count, 50 bytes per facet).
pub fn stl_binary(triangles: &[([f64; 3], [[f64; 3]; 3])]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(84 + triangles.len() * 50);
    let header = b"Cadpad candidate kernel binary STL";
    bytes.extend_from_slice(header);
    bytes.resize(80, 0);
    bytes.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
    for (normal, corners) in triangles {
        for value in normal.iter().chain(corners.iter().flatten()) {
            bytes.extend_from_slice(&(*value as f32).to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes
}

/// Intersect a segment with the axis-aligned plane `coord[axis] = offset`.
pub fn segment_plane_intersection(
    a: [f64; 3],
    b: [f64; 3],
    axis: usize,
    offset: f64,
) -> Option<[f64; 3]> {
    let va = a[axis] - offset;
    let vb = b[axis] - offset;
    if va.abs() <= TOL_MM && vb.abs() <= TOL_MM {
        return Some(a);
    }
    if va.abs() <= TOL_MM {
        return Some(a);
    }
    if vb.abs() <= TOL_MM {
        return Some(b);
    }
    if (va < 0.0 && vb > 0.0) || (va > 0.0 && vb < 0.0) {
        let t = va / (va - vb);
        return Some([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]);
    }
    None
}

pub fn validate_deflection(value: Option<&Value>) -> Result<f64, crate::WorkerError> {
    let deflection = match value {
        None | Some(Value::Null) => DEFAULT_DEFLECTION,
        Some(value) => value.as_f64().ok_or_else(|| {
            crate::WorkerError::invalid_parameter(
                "deflection",
                "parameter `deflection` must be a number",
            )
        })?,
    };
    if !deflection.is_finite() || deflection <= 0.0 || deflection > DEFAULT_DEFLECTION {
        return Err(crate::WorkerError::invalid_parameter(
            "deflection",
            "parameter `deflection` must be greater than 0 and at most 0.1 mm",
        ));
    }
    Ok(deflection)
}
