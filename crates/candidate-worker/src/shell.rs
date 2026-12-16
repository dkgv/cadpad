//! Exact hollow box shell geometry with optional top/bottom openings and
//! optional planar chamfers on the four outer vertical edges.
//!
//! A shelled box is represented as an outer prism (rectangle or rectangle with
//! four chamfered corners) minus an inner rectangular cavity prism. Every
//! boundary face is planar and explicitly stored, so face areas, perimeters,
//! centroids, roles, edges and a watertight display mesh stay exact.

use crate::WorkerError;
use crate::geometry::{
    Axis, Bounds, BoxShape, MassProperties, Mat3, TOL_MM, add, distance, dot, normalize, scale,
    sha256_hex_str, sub,
};
use crate::primitives::{CURVE_LINE, EdgeInfo, SURFACE_PLANE, FaceInfo, parallel_axis_shift};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use cadpad_kernel::{Aabb3, Point3, spatial::Bvh};
use serde_json::json;
use std::f64::consts::PI;

#[derive(Clone, Debug)]
pub struct ShellFace {
    pub normal: [f64; 3],
    pub outer: Vec<[f64; 3]>,
    pub holes: Vec<Vec<[f64; 3]>>,
    pub area: f64,
    pub perimeter: f64,
    pub center: [f64; 3],
    pub base_role: Option<&'static str>,
    pub inner: bool,
    pub outer_surface: bool,
    pub floor: bool,
    pub chamfer: bool,
}

impl ShellFace {
    fn new(
        normal: [f64; 3],
        outer: Vec<[f64; 3]>,
        holes: Vec<Vec<[f64; 3]>>,
        base_role: Option<&'static str>,
        inner: bool,
        outer_surface: bool,
        floor: bool,
        chamfer: bool,
    ) -> Self {
        let normal = normalize(normal);
        let (area, center) = ring_moments(&outer, &holes);
        let mut perimeter = loop_perimeter(&outer);
        for hole in &holes {
            perimeter += loop_perimeter(hole);
        }
        Self {
            normal,
            outer,
            holes,
            area,
            perimeter,
            center,
            base_role,
            inner,
            outer_surface,
            floor,
            chamfer,
        }
    }

}

fn loop_perimeter(points: &[[f64; 3]]) -> f64 {
    let mut total = 0.0;
    for index in 0..points.len() {
        total += distance(points[index], points[(index + 1) % points.len()]);
    }
    total
}

/// Area and area centroid of a convex planar outer loop minus convex planar
/// hole loops (all loops lie in one plane).
fn ring_moments(outer: &[[f64; 3]], holes: &[Vec<[f64; 3]>]) -> (f64, [f64; 3]) {
    let mut area = 0.0;
    let mut moment = [0.0; 3];
    let collect = |points: &[[f64; 3]], sign: f64, area: &mut f64, moment: &mut [f64; 3]| {
        if points.len() < 3 {
            return;
        }
        let origin = points[0];
        for index in 1..points.len() - 1 {
            let a = points[index];
            let b = points[index + 1];
            let cross = [
                (a[1] - origin[1]) * (b[2] - origin[2])
                    - (a[2] - origin[2]) * (b[1] - origin[1]),
                (a[2] - origin[2]) * (b[0] - origin[0])
                    - (a[0] - origin[0]) * (b[2] - origin[2]),
                (a[0] - origin[0]) * (b[1] - origin[1])
                    - (a[1] - origin[1]) * (b[0] - origin[0]),
            ];
            let triangle_area =
                0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
            if triangle_area <= 0.0 {
                continue;
            }
            *area += sign * triangle_area;
            let centroid = [
                (origin[0] + a[0] + b[0]) / 3.0,
                (origin[1] + a[1] + b[1]) / 3.0,
                (origin[2] + a[2] + b[2]) / 3.0,
            ];
            for axis in 0..3 {
                moment[axis] += sign * triangle_area * centroid[axis];
            }
        }
    };
    collect(outer, 1.0, &mut area, &mut moment);
    for hole in holes {
        collect(hole, -1.0, &mut area, &mut moment);
    }
    let center = if area.abs() > 1e-15 {
        [moment[0] / area, moment[1] / area, moment[2] / area]
    } else {
        [0.0; 3]
    };
    (area, center)
}

/// 2D polygon moments for a counter-clockwise loop in the XY plane.
struct PolygonMoments2 {
    area: f64,
    mx: f64,
    my: f64,
    ix: f64, // integral x^2 dA
    iy: f64, // integral y^2 dA
    ixy: f64,
}

fn polygon_moments_2d(points: &[[f64; 2]]) -> PolygonMoments2 {
    let mut area = 0.0;
    let mut mx = 0.0;
    let mut my = 0.0;
    let mut ix = 0.0;
    let mut iy = 0.0;
    let mut ixy = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        area += cross;
        mx += (a[0] + b[0]) * cross;
        my += (a[1] + b[1]) * cross;
        ix += (a[0] * a[0] + a[0] * b[0] + b[0] * b[0]) * cross;
        iy += (a[1] * a[1] + a[1] * b[1] + b[1] * b[1]) * cross;
        ixy += (a[0] * b[1] + 2.0 * a[0] * a[1] + 2.0 * b[0] * b[1] + b[0] * a[1]) * cross;
    }
    PolygonMoments2 {
        area: 0.5 * area,
        mx: mx / 6.0,
        my: my / 6.0,
        ix: ix / 12.0,
        iy: iy / 12.0,
        ixy: ixy / 24.0,
    }
}

fn prism_mass_properties(points: &[[f64; 2]], z0: f64, z1: f64) -> MassProperties {
    let moments = polygon_moments_2d(points);
    let a = moments.area;
    let h = z1 - z0;
    let vz = (z1 * z1 - z0 * z0) * 0.5;
    let vz2 = (z1 * z1 * z1 - z0 * z0 * z0) / 3.0;
    let volume = a * h;
    let cx = moments.mx / a;
    let cy = moments.my / a;
    let cz = vz / h;
    let jxx = h * moments.iy + a * vz2;
    let jyy = h * moments.ix + a * vz2;
    let jzz = h * (moments.ix + moments.iy);
    let jxy = h * moments.ixy;
    let jxz = moments.mx * vz;
    let jyz = moments.my * vz;
    let inertia = [
        [
            jxx - volume * (cy * cy + cz * cz),
            -(jxy - volume * cx * cy),
            -(jxz - volume * cx * cz),
        ],
        [
            -(jxy - volume * cx * cy),
            jyy - volume * (cx * cx + cz * cz),
            -(jyz - volume * cy * cz),
        ],
        [
            -(jxz - volume * cx * cz),
            -(jyz - volume * cy * cz),
            jzz - volume * (cx * cx + cy * cy),
        ],
    ];
    MassProperties {
        volume,
        area: 0.0,
        centroid: [cx, cy, cz],
        inertia,
    }
}

fn subtract_mass(total: MassProperties, removed: MassProperties) -> MassProperties {
    let volume = total.volume - removed.volume;
    let centroid = [
        (total.volume * total.centroid[0] - removed.volume * removed.centroid[0]) / volume,
        (total.volume * total.centroid[1] - removed.volume * removed.centroid[1]) / volume,
        (total.volume * total.centroid[2] - removed.volume * removed.centroid[2]) / volume,
    ];
    let total_shifted = parallel_axis_shift(total.inertia, total.volume, sub(total.centroid, centroid));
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

#[derive(Clone, Debug)]
pub struct ShellBoxShape {
    pub base: BoxShape,
    pub thickness: f64,
    pub feature_id: String,
    pub opening_top: bool,
    pub opening_bottom: bool,
    /// Chamfer distance for the four XY corners in CCW order:
    /// `(min_x,min_y)`, `(max_x,min_y)`, `(max_x,max_y)`, `(min_x,max_y)`.
    pub corner_chamfers: [f64; 4],
    pub chamfer_id: Option<String>,
    pub faces: Vec<ShellFace>,
    pub edges: Vec<([f64; 3], [f64; 3])>,
    pub incidence: Vec<Vec<usize>>,
    pub mass: MassProperties,
}

fn shell_failure(feature_id: &str, kind: &str, params: &str, detail: impl Into<String>) -> String {
    format!(
        "Feature `{feature_id}` ({kind}) failed [params: {params}]: {}",
        detail.into()
    )
}

fn normalize2(v: [f64; 2]) -> [f64; 2] {
    let length = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if length <= 0.0 {
        [1.0, 0.0]
    } else {
        [v[0] / length, v[1] / length]
    }
}

impl ShellBoxShape {
    pub fn new(
        base: &BoxShape,
        thickness: f64,
        faces_selector: &str,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let params_text = format!("thickness={thickness}, faces={faces_selector:?}");
        if !thickness.is_finite() || thickness <= 0.0 {
            return Err(WorkerError::invalid_parameter(
                "thickness",
                shell_failure(
                    feature_id,
                    "shell",
                    &params_text,
                    format!("shell thickness must be positive and finite; thickness={thickness}"),
                ),
            )
            .feature(feature_id)
            .with_param("thickness"));
        }
        let (opening_top, opening_bottom) = match faces_selector {
            "top" => (true, false),
            "bottom" => (false, true),
            "all" => {
                return Err(WorkerError::new(
                    "SHELL_FAILED",
                    shell_failure(
                        feature_id,
                        "shell",
                        &params_text,
                        format!(
                            "shell could not be built for thickness={thickness} mm with faces=all; opening every face is not supported"
                        ),
                    ),
                )
                .feature(feature_id)
                .with_param("thickness"));
            }
            "both" | "top_bottom" => (true, true),
            other => {
                return Err(WorkerError::invalid_parameter(
                    "faces",
                    shell_failure(
                        feature_id,
                        "shell",
                        &params_text,
                        format!("unsupported shell face selector `{other}`"),
                    ),
                )
                .feature(feature_id)
                .with_param("faces"));
            }
        };
        let size = base.size();
        let mut limit = size[0].min(size[1]) * 0.5;
        if !opening_top && !opening_bottom {
            limit = limit.min(size[2] * 0.5);
        }
        if thickness >= limit - TOL_MM {
            return Err(WorkerError::new(
                "SHELL_THICKNESS_COLLAPSES",
                shell_failure(
                    feature_id,
                    "shell",
                    &params_text,
                    format!(
                        "shell could not be built: thickness={thickness} mm; minimum wall supported by the part is {limit} mm; no thinner wall was substituted"
                    ),
                ),
            )
            .feature(feature_id)
            .with_param("thickness"));
        }
        let shape = Self {
            base: base.clone(),
            thickness,
            feature_id: feature_id.to_owned(),
            opening_top,
            opening_bottom,
            corner_chamfers: [0.0; 4],
            chamfer_id: None,
            faces: Vec::new(),
            edges: Vec::new(),
            incidence: Vec::new(),
            mass: MassProperties {
                volume: 0.0,
                area: 0.0,
                centroid: [0.0; 3],
                inertia: [[0.0; 3]; 3],
            },
        };
        Ok(shape.rebuild())
    }

    pub fn with_outer_vertical_chamfer(
        &self,
        distances: [f64; 4],
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if self.chamfer_id.is_some() || self.corner_chamfers.iter().any(|value| *value > 0.0) {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                shell_failure(
                    feature_id,
                    "chamfer",
                    "edges=outer_vertical",
                    "the shelled box already has chamfered vertical edges",
                ),
            )
            .feature(feature_id)
            .with_param("edges"));
        }
        let size = self.base.size();
        let width = size[0];
        let depth = size[1];
        let distances = distances;
        for (corner, value) in distances.iter().enumerate() {
            if !value.is_finite() || *value <= 0.0 {
                return Err(WorkerError::invalid_parameter(
                    "distance",
                    shell_failure(
                        feature_id,
                        "chamfer",
                        "edges=outer_vertical",
                        format!("chamfer distance must be positive and finite; distance={value}"),
                    ),
                )
                .feature(feature_id));
            }
            let _ = corner;
            let wall_limit = self.thickness * 2.0;
            if *value >= wall_limit - TOL_MM {
                return Err(WorkerError::new(
                    "CHAMFER_DISTANCE_TOO_LARGE",
                    shell_failure(
                        feature_id,
                        "chamfer",
                        "edges=outer_vertical",
                        format!(
                            "distance={value} mm exceeds the shell wall allowance {} mm on part bounds {} x {} x {} mm",
                            wall_limit, size[0], size[1], size[2]
                        ),
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
        }
        let edges = [
            (0usize, 1usize, width),
            (1, 2, depth),
            (2, 3, width),
            (3, 0, depth),
        ];
        for (a, b, length) in edges {
            let total = distances[a] + distances[b];
            if total >= length - TOL_MM {
                return Err(WorkerError::new(
                    "CHAMFER_DISTANCE_TOO_LARGE",
                    shell_failure(
                        feature_id,
                        "chamfer",
                        "edges=outer_vertical",
                        format!(
                            "distance={} mm exceeds the support face boundary distance {length} mm on part bounds {} x {} x {} mm",
                            total.max(distances[a]).max(distances[b]),
                            size[0],
                            size[1],
                            size[2]
                        ),
                    ),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
        }
        let mut next = self.clone();
        next.corner_chamfers = distances;
        next.chamfer_id = Some(feature_id.to_owned());
        Ok(next.rebuild())
    }

    pub fn has_chamfer(&self) -> bool {
        self.chamfer_id.is_some()
    }

    fn outer_footprint(&self) -> Vec<[f64; 2]> {
        let [x0, y0, _] = self.base.min;
        let [x1, y1, _] = self.base.max;
        let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let directions = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]];
        let mut points = Vec::with_capacity(8);
        for index in 0..4 {
            let d = self.corner_chamfers[index];
            if d <= 0.0 {
                points.push(corners[index]);
            } else {
                let incoming = directions[(index + 3) % 4];
                let outgoing = directions[index];
                let corner = corners[index];
                points.push([
                    corner[0] - incoming[0] * d,
                    corner[1] - incoming[1] * d,
                ]);
                points.push([
                    corner[0] + outgoing[0] * d,
                    corner[1] + outgoing[1] * d,
                ]);
            }
        }
        points
    }

    fn inner_rect(&self) -> ([f64; 2], [f64; 2]) {
        let t = self.thickness;
        (
            [self.base.min[0] + t, self.base.min[1] + t],
            [self.base.max[0] - t, self.base.max[1] - t],
        )
    }

    fn inner_z(&self) -> (f64, f64) {
        let t = self.thickness;
        (
            if self.opening_bottom {
                self.base.min[2]
            } else {
                self.base.min[2] + t
            },
            if self.opening_top {
                self.base.max[2]
            } else {
                self.base.max[2] - t
            },
        )
    }

    fn corner_for_outer_vertical_edge(&self, index: usize) -> Option<usize> {
        let (a, b) = *self.edges.get(index)?;
        if (a[0] - b[0]).abs() > TOL_MM || (a[1] - b[1]).abs() > TOL_MM {
            return None;
        }
        if (a[2] - b[2]).abs() <= TOL_MM {
            return None;
        }
        let z_low = self.base.min[2].min(self.base.max[2]);
        let z_high = self.base.min[2].max(self.base.max[2]);
        if (a[2].min(b[2]) - z_low).abs() > TOL_MM || (a[2].max(b[2]) - z_high).abs() > TOL_MM {
            return None;
        }
        let corners = [
            [self.base.min[0], self.base.min[1]],
            [self.base.max[0], self.base.min[1]],
            [self.base.max[0], self.base.max[1]],
            [self.base.min[0], self.base.max[1]],
        ];
        corners
            .iter()
            .position(|corner| (corner[0] - a[0]).abs() <= TOL_MM && (corner[1] - a[1]).abs() <= TOL_MM)
    }

    fn rebuild(mut self) -> Self {
        let [_x0, _y0, z0] = self.base.min;
        let [_x1, _y1, z1] = self.base.max;
        let footprint = self.outer_footprint();
        let ([ix0, iy0], [ix1, iy1]) = self.inner_rect();
        let (iz0, iz1) = self.inner_z();

        let outer_at = |z: f64| footprint.iter().map(|p| [p[0], p[1], z]).collect::<Vec<_>>();
        let inner_rect_ccw = |z: f64| {
            vec![
                [ix0, iy0, z],
                [ix1, iy0, z],
                [ix1, iy1, z],
                [ix0, iy1, z],
            ]
        };

        let mut faces: Vec<ShellFace> = Vec::new();
        // Outer side walls.
        for index in 0..footprint.len() {
            let a = footprint[index];
            let b = footprint[(index + 1) % footprint.len()];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let normal = normalize2([dy, -dx]);
            let normal3 = [normal[0], normal[1], 0.0];
            let role = if normal[0] > 0.999 {
                Some("x_max")
            } else if normal[0] < -0.999 {
                Some("x_min")
            } else if normal[1] > 0.999 {
                Some("y_max")
            } else if normal[1] < -0.999 {
                Some("y_min")
            } else {
                None
            };
            let chamfer = role.is_none();
            faces.push(ShellFace::new(
                normal3,
                vec![
                    [a[0], a[1], z0],
                    [b[0], b[1], z0],
                    [b[0], b[1], z1],
                    [a[0], a[1], z1],
                ],
                Vec::new(),
                role,
                false,
                true,
                false,
                chamfer,
            ));
        }
        // Inner cavity walls.
        let inner_walls: [([[f64; 3]; 4], [f64; 3]); 4] = [
            (
                [
                    [ix0, iy0, iz0],
                    [ix0, iy1, iz0],
                    [ix0, iy1, iz1],
                    [ix0, iy0, iz1],
                ],
                [1.0, 0.0, 0.0],
            ),
            (
                [
                    [ix1, iy1, iz0],
                    [ix1, iy0, iz0],
                    [ix1, iy0, iz1],
                    [ix1, iy1, iz1],
                ],
                [-1.0, 0.0, 0.0],
            ),
            (
                [
                    [ix1, iy0, iz0],
                    [ix0, iy0, iz0],
                    [ix0, iy0, iz1],
                    [ix1, iy0, iz1],
                ],
                [0.0, 1.0, 0.0],
            ),
            (
                [
                    [ix0, iy1, iz0],
                    [ix1, iy1, iz0],
                    [ix1, iy1, iz1],
                    [ix0, iy1, iz1],
                ],
                [0.0, -1.0, 0.0],
            ),
        ];
        for (corners, normal) in inner_walls {
            faces.push(ShellFace::new(
                normal,
                corners.to_vec(),
                Vec::new(),
                None,
                true,
                false,
                false,
                false,
            ));
        }
        // Bottom and top faces / rims.
        if self.opening_bottom {
            faces.push(ShellFace::new(
                [0.0, 0.0, -1.0],
                outer_at(z0),
                vec![inner_rect_ccw(z0)],
                Some("bottom"),
                false,
                true,
                false,
                false,
            ));
        } else {
            faces.push(ShellFace::new(
                [0.0, 0.0, -1.0],
                outer_at(z0),
                Vec::new(),
                Some("bottom"),
                false,
                true,
                false,
                false,
            ));
            faces.push(ShellFace::new(
                [0.0, 0.0, 1.0],
                inner_rect_ccw(iz0),
                Vec::new(),
                None,
                true,
                false,
                true,
                false,
            ));
        }
        if self.opening_top {
            faces.push(ShellFace::new(
                [0.0, 0.0, 1.0],
                outer_at(z1),
                vec![inner_rect_ccw(z1)],
                Some("top"),
                false,
                true,
                false,
                false,
            ));
        } else {
            faces.push(ShellFace::new(
                [0.0, 0.0, 1.0],
                outer_at(z1),
                Vec::new(),
                Some("top"),
                false,
                true,
                false,
                false,
            ));
            faces.push(ShellFace::new(
                [0.0, 0.0, -1.0],
                inner_rect_ccw(iz1),
                Vec::new(),
                None,
                true,
                false,
                false,
                false,
            ));
        }
        // Deduplicated boundary edges and face incidence from the face loops.
        let mut edge_map: std::collections::BTreeMap<([i64; 3], [i64; 3]), (([f64; 3], [f64; 3]), Vec<usize>)> =
            std::collections::BTreeMap::new();
        for (face_index, face) in faces.iter().enumerate() {
            for points in std::iter::once(&face.outer).chain(face.holes.iter()) {
                for index in 0..points.len() {
                    let a = points[index];
                    let b = points[(index + 1) % points.len()];
                    let (ka, kb) = (quantize(a), quantize(b));
                    let (key, endpoints) = if ka <= kb {
                        ((ka, kb), (a, b))
                    } else {
                        ((kb, ka), (b, a))
                    };
                    let entry = edge_map.entry(key).or_insert((endpoints, Vec::new()));
                    if !entry.1.contains(&face_index) {
                        entry.1.push(face_index);
                    }
                }
            }
        }
        let mut edges = Vec::with_capacity(edge_map.len());
        let mut incidence = Vec::with_capacity(edge_map.len());
        for (_, (endpoints, faces)) in edge_map {
            edges.push(endpoints);
            incidence.push(faces);
        }

        // Volume and mass properties: outer prism minus inner cavity prism.
        let outer_2d: Vec<[f64; 2]> = footprint.clone();
        let inner_2d = [[ix0, iy0], [ix1, iy0], [ix1, iy1], [ix0, iy1]];
        let outer_mass = prism_mass_properties(&outer_2d, z0, z1);
        let inner_mass = prism_mass_properties(&inner_2d, iz0, iz1);
        let mut mass = subtract_mass(outer_mass, inner_mass);
        mass.area = faces.iter().map(|face| face.area).sum();

        self.faces = faces;
        self.edges = edges;
        self.incidence = incidence;
        self.mass = mass;
        self
    }

    pub fn feature_id(&self) -> &str {
        &self.base.feature_id
    }

    pub fn shell_id(&self) -> &str {
        &self.feature_id
    }

    pub fn fingerprint(&self) -> String {
        sha256_hex_str(
            &json!({
                "kind": "shell_box",
                "base": self.base.fingerprint(),
                "thickness": self.thickness,
                "shell": self.feature_id,
                "opening_top": self.opening_top,
                "opening_bottom": self.opening_bottom,
                "corner_chamfers": self.corner_chamfers,
                "chamfer": self.chamfer_id,
            })
            .to_string(),
        )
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
        let mut points = Vec::new();
        for face in &self.faces {
            for point in &face.outer {
                points.push(rotation.mul_vec(*point));
            }
        }
        Bounds::from_points(points)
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
            surface_type: "PLANE",
            type_code: SURFACE_PLANE,
            area: face.area,
            perimeter: face.perimeter,
            curved_perimeter: 0.0,
            center: face.center,
            normal: Some(face.normal),
            radius: None,
            bottom_radius: None,
            top_radius: None,
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let (a, b) = self.edges[index];
        EdgeInfo {
            curve_type: "LINE",
            type_code: CURVE_LINE,
            length: distance(a, b),
            center: scale(add(a, b), 0.5),
            radius: None,
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let face = &self.faces[index];
        Bounds::from_points(
            face.outer
                .iter()
                .copied()
                .chain(face.holes.iter().flatten().copied())
                .map(|point| rotation.mul_vec(point)),
        )
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let (a, b) = self.edges[index];
        Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        self.edges.get(index).copied()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let mut best = [0.0; 3];
        let mut best_value = f64::NEG_INFINITY;
        for face in &self.faces {
            for point in &face.outer {
                let value = dot(direction, *point);
                if value > best_value {
                    best_value = value;
                    best = *point;
                }
            }
        }
        best
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let base = &self.base.feature_id;
        let mut roles = Vec::new();
        for (index, face) in self.faces.iter().enumerate() {
            if let Some(role) = face.base_role {
                roles.push((format!("{base}/{role}"), index));
                if role == "top" || role == "bottom" {
                    roles.push((role.to_owned(), index));
                }
            }
            if face.inner {
                roles.push((format!("{}/inner", self.feature_id), index));
                roles.push((format!("{}/surface", self.feature_id), index));
                if face.floor {
                    roles.push((format!("{}/floor", self.feature_id), index));
                }
            }
            if face.outer_surface {
                roles.push((format!("{}/outer", self.feature_id), index));
            }
            if face.chamfer
                && let Some(chamfer_id) = &self.chamfer_id
            {
                roles.push((format!("{chamfer_id}/surface"), index));
            }
        }
        roles
    }

    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        self.incidence.clone()
    }

    /// Map an outer vertical boundary edge ordinal to one of the four box
    /// corners, for chamfer selection.
    pub fn outer_vertical_corner(&self, index: usize) -> Option<usize> {
        self.corner_for_outer_vertical_edge(index)
    }

    pub fn chamfer_selector_support(&self) -> bool {
        self.chamfer_id.is_none() && self.corner_chamfers.iter().all(|value| *value == 0.0)
    }
}


// ---------------------------------------------------------------------------
// Shelled prism: general z-axis extrusion with a uniform inward-offset cavity
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPrismBaseKind {
    Box,
    Cylinder,
    Extrude,
}

#[derive(Clone, Copy, Debug)]
pub enum ShellPrismFaceKind {
    OuterSide(usize),
    InnerSide(usize),
    OuterBottom,
    InnerFloor,
    OuterTop,
    InnerCeiling,
    TopRim,
    BottomRim,
}

#[derive(Clone, Debug)]
pub struct ShellPrismShape {
    pub feature_id: String,
    pub shell_id: String,
    pub base_feature_id: String,
    pub base_kind: ShellPrismBaseKind,
    pub finish_id: Option<String>,
    pub thickness: f64,
    pub opening_top: bool,
    pub opening_bottom: bool,
    pub outer: ExtrudeShape,
    pub inner: ExtrudeShape,
    pub faces: Vec<ShellPrismFaceKind>,
    pub edges: Vec<EdgeGeometry3D>,
    pub mass: MassProperties,
}

fn shell_prism_error(feature_id: &str, detail: impl Into<String>) -> WorkerError {
    WorkerError::new(
        "SHELL_FAILED",
        shell_failure(feature_id, "shell", "thickness", detail),
    )
    .feature(feature_id)
    .with_param("thickness")
}

fn offset_failure(feature_id: &str, detail: impl Into<String>) -> WorkerError {
    shell_prism_error(feature_id, detail)
}

fn unit2(v: [f64; 2]) -> [f64; 2] {
    let length = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if length <= 0.0 {
        [1.0, 0.0]
    } else {
        [v[0] / length, v[1] / length]
    }
}

fn left_normal(d: [f64; 2]) -> [f64; 2] {
    unit2([-d[1], d[0]])
}

fn offset_polygon_inward(
    loop_value: &ProfileLoop,
    distance: f64,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let count = loop_value.segments.len();
    if count < 3 {
        return Err(offset_failure(
            feature_id,
            "shell offset requires a polygon profile with at least three segments",
        ));
    }
    let mut starts = Vec::with_capacity(count);
    let mut directions = Vec::with_capacity(count);
    let mut normals = Vec::with_capacity(count);
    for segment in &loop_value.segments {
        let ProfileSegment::Line { start, end } = segment else {
            return Err(offset_failure(
                feature_id,
                "shell offset encountered an unexpected arc segment in a polygon profile",
            ));
        };
        let d = unit2([end[0] - start[0], end[1] - start[1]]);
        if (end[0] - start[0]).abs() + (end[1] - start[1]).abs() <= 1.0e-12 {
            return Err(offset_failure(
                feature_id,
                "shell offset encountered a zero-length polygon segment",
            ));
        }
        starts.push(*start);
        directions.push(d);
        normals.push(left_normal(d));
    }
    let mut start_points = vec![[0.0; 2]; count];
    let mut end_points = vec![[0.0; 2]; count];
    let mut arcs: Vec<Option<ProfileSegment>> = vec![None; count];
    for index in 0..count {
        let previous = (index + count - 1) % count;
        let point = starts[index];
        let d_prev = directions[previous];
        let d_curr = directions[index];
        let n_prev = normals[previous];
        let n_curr = normals[index];
        let a = [
            point[0] + distance * n_prev[0],
            point[1] + distance * n_prev[1],
        ];
        let b = [
            point[0] + distance * n_curr[0],
            point[1] + distance * n_curr[1],
        ];
        let cross = d_prev[0] * d_curr[1] - d_prev[1] * d_curr[0];
        let dotv = d_prev[0] * d_curr[0] + d_prev[1] * d_curr[1];
        let turn = cross.atan2(dotv);
        if turn > 1.0e-9 {
            if cross.abs() <= 1.0e-12 {
                return Err(offset_failure(
                    feature_id,
                    "shell offset cannot resolve a degenerate convex corner",
                ));
            }
            let diff = [b[0] - a[0], b[1] - a[1]];
            let s = (diff[0] * d_curr[1] - diff[1] * d_curr[0]) / cross;
            let miter = [
                a[0] + s * d_prev[0],
                a[1] + s * d_prev[1],
            ];
            end_points[previous] = miter;
            start_points[index] = miter;
        } else if turn < -1.0e-9 {
            end_points[previous] = a;
            start_points[index] = b;
            let start_angle = n_prev[1].atan2(n_prev[0]);
            arcs[index] = Some(ProfileSegment::Arc {
                center: point,
                radius: distance,
                start_angle,
                sweep: turn,
                start: a,
                end: b,
            });
        } else {
            let joint = [
                0.5 * (a[0] + b[0]),
                0.5 * (a[1] + b[1]),
            ];
            end_points[previous] = joint;
            start_points[index] = joint;
        }
    }
    let mut segments = Vec::new();
    for index in 0..count {
        let start = start_points[index];
        let end = end_points[index];
        let length = ((end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2)).sqrt();
        if length > 1.0e-9 {
            segments.push(ProfileSegment::Line { start, end });
        }
        let next = (index + 1) % count;
        if let Some(arc) = &arcs[next] {
            segments.push(arc.clone());
        }
    }
    if segments.len() < 3 {
        return Err(offset_failure(
            feature_id,
            "shell offset collapsed the polygon profile",
        ));
    }
    Ok(ProfileLoop { segments })
}

fn shell_collapse_error(
    feature_id: &str,
    thickness: f64,
    faces_selector: &str,
    min_wall: f64,
) -> WorkerError {
    WorkerError::new(
        "SHELL_THICKNESS_COLLAPSES",
        shell_failure(
            feature_id,
            "shell",
            &format!("thickness={thickness}, faces={faces_selector:?}"),
            format!(
                "shell could not be built: thickness={thickness} mm; minimum wall supported by the part is {min_wall:.6} mm; no thinner wall was substituted"
            ),
        ),
    )
    .feature(feature_id)
    .with_param("thickness")
}

fn segment_aabb_2d(segment: &ProfileSegment) -> Aabb3 {
    match segment {
        ProfileSegment::Line { start, end } => Aabb3 {
            min: Point3::new(start[0].min(end[0]), start[1].min(end[1]), 0.0),
            max: Point3::new(start[0].max(end[0]), start[1].max(end[1]), 1.0),
        },
        ProfileSegment::Arc {
            center,
            radius,
            start_angle,
            sweep,
            start,
            end,
        } => {
            let mut min_x = start[0].min(end[0]);
            let mut max_x = start[0].max(end[0]);
            let mut min_y = start[1].min(end[1]);
            let mut max_y = start[1].max(end[1]);
            let angle_in_arc = |theta: f64| {
                let rel = (theta - start_angle).rem_euclid(2.0 * PI);
                if *sweep >= 0.0 {
                    rel <= *sweep + 1.0e-12 || rel >= 2.0 * PI - 1.0e-12
                } else {
                    let neg_rel = (*start_angle - theta).rem_euclid(2.0 * PI);
                    neg_rel <= (-*sweep) + 1.0e-12 || neg_rel >= 2.0 * PI - 1.0e-12
                }
            };
            for k in 0..4 {
                let theta = (k as f64) * 0.5 * PI;
                if angle_in_arc(theta) {
                    let px = center[0] + radius * theta.cos();
                    let py = center[1] + radius * theta.sin();
                    min_x = min_x.min(px);
                    max_x = max_x.max(px);
                    min_y = min_y.min(py);
                    max_y = max_y.max(py);
                }
            }
            Aabb3 {
                min: Point3::new(min_x, min_y, 0.0),
                max: Point3::new(max_x, max_y, 1.0),
            }
        }
    }
}

fn angle_on_arc(theta: f64, start_angle: f64, sweep: f64) -> bool {
    if sweep.abs() >= 2.0 * PI - 1.0e-9 {
        return true;
    }
    if sweep >= 0.0 {
        let rel = (theta - start_angle).rem_euclid(2.0 * PI);
        rel <= sweep + 1.0e-9 || rel >= 2.0 * PI - 1.0e-9
    } else {
        let rel = (start_angle - theta).rem_euclid(2.0 * PI);
        rel <= (-sweep) + 1.0e-9 || rel >= 2.0 * PI - 1.0e-9
    }
}

fn segments_intersect_2d(a: &ProfileSegment, b: &ProfileSegment) -> bool {
    match (a, b) {
        (
            ProfileSegment::Line { start: a0, end: a1 },
            ProfileSegment::Line { start: b0, end: b1 },
        ) => {
            let da = [a1[0] - a0[0], a1[1] - a0[1]];
            let db = [b1[0] - b0[0], b1[1] - b0[1]];
            let denom = da[0] * db[1] - da[1] * db[0];
            let diff = [b0[0] - a0[0], b0[1] - a0[1]];
            if denom.abs() > 1.0e-12 {
                let t = (diff[0] * db[1] - diff[1] * db[0]) / denom;
                let u = (diff[0] * da[1] - diff[1] * da[0]) / denom;
                t >= -1.0e-9 && t <= 1.0 + 1.0e-9 && u >= -1.0e-9 && u <= 1.0 + 1.0e-9
            } else {
                let cross_col = diff[0] * da[1] - diff[1] * da[0];
                let len_sq = da[0] * da[0] + da[1] * da[1];
                if len_sq <= 1.0e-18 || cross_col.abs() > 1.0e-9 * len_sq.sqrt() {
                    return false;
                }
                let t0 = (diff[0] * da[0] + diff[1] * da[1]) / len_sq;
                let t1 = t0 + (db[0] * da[0] + db[1] * da[1]) / len_sq;
                t0.max(t1) >= -1.0e-9 && t0.min(t1) <= 1.0 + 1.0e-9
            }
        }
        (
            ProfileSegment::Line { start, end },
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            },
        )
        | (
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                ..
            },
            ProfileSegment::Line { start, end },
        ) => {
            let d = [end[0] - start[0], end[1] - start[1]];
            let f = [start[0] - center[0], start[1] - center[1]];
            let qa = d[0] * d[0] + d[1] * d[1];
            if qa <= 1.0e-18 {
                return false;
            }
            let qb = 2.0 * (f[0] * d[0] + f[1] * d[1]);
            let qc = f[0] * f[0] + f[1] * f[1] - radius * radius;
            let disc = qb * qb - 4.0 * qa * qc;
            if disc < -1.0e-9 * qa {
                return false;
            }
            let root = disc.max(0.0).sqrt();
            for t in [(-qb - root) / (2.0 * qa), (-qb + root) / (2.0 * qa)] {
                if t >= -1.0e-9 && t <= 1.0 + 1.0e-9 {
                    let px = start[0] + t * d[0];
                    let py = start[1] + t * d[1];
                    let theta = (py - center[1]).atan2(px - center[0]);
                    if angle_on_arc(theta, *start_angle, *sweep) {
                        return true;
                    }
                }
            }
            false
        }
        (
            ProfileSegment::Arc {
                center: c1,
                radius: r1,
                start_angle: s1,
                sweep: w1,
                ..
            },
            ProfileSegment::Arc {
                center: c2,
                radius: r2,
                start_angle: s2,
                sweep: w2,
                ..
            },
        ) => {
            let dx = c2[0] - c1[0];
            let dy = c2[1] - c1[1];
            let d = (dx * dx + dy * dy).sqrt();
            if d > r1 + r2 + 1.0e-9 || d < (r1 - r2).abs() - 1.0e-9 {
                return false;
            }
            if d <= 1.0e-12 {
                return (r1 - r2).abs() <= 1.0e-9;
            }
            let a_dist = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
            let h_sq = (r1 * r1 - a_dist * a_dist).max(0.0);
            let h = h_sq.sqrt();
            let xm = c1[0] + a_dist * dx / d;
            let ym = c1[1] + a_dist * dy / d;
            for sign in [-1.0, 1.0] {
                let px = xm + sign * h * (-dy) / d;
                let py = ym + sign * h * dx / d;
                let t1 = (py - c1[1]).atan2(px - c1[0]);
                let t2 = (py - c2[1]).atan2(px - c2[0]);
                if angle_on_arc(t1, *s1, *w1) && angle_on_arc(t2, *s2, *w2) {
                    return true;
                }
            }
            false
        }
    }
}

pub fn loop_self_intersects_bvh(loop_value: &ProfileLoop) -> bool {
    let n = loop_value.segments.len();
    if n < 3 {
        return false;
    }
    let aabbs: Vec<Aabb3> = loop_value.segments.iter().map(segment_aabb_2d).collect();
    let bvh = Bvh::build_with_tolerance(&aabbs, TOL_MM);
    for (i, aabb) in aabbs.iter().enumerate() {
        for j in bvh.query_box(*aabb) {
            if j <= i {
                continue;
            }
            if j == (i + 1) % n || i == (j + 1) % n {
                continue;
            }
            if segments_intersect_2d(&loop_value.segments[i], &loop_value.segments[j]) {
                return true;
            }
        }
    }
    false
}

/// Offset a 2D CCW polygon loop by a signed `distance` (`> 0` outward, `< 0` inward).
pub fn offset_polygon_signed(
    loop_value: &ProfileLoop,
    distance: f64,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let inward = -distance;
    let count = loop_value.segments.len();
    if count < 3 {
        return Err(WorkerError::new(
            "OFFSET_COLLAPSES",
            format!("Feature `{feature_id}` offset requires at least three polygon segments"),
        )
        .feature(feature_id)
        .with_param("distance"));
    }
    let mut starts = Vec::with_capacity(count);
    let mut directions = Vec::with_capacity(count);
    let mut normals = Vec::with_capacity(count);
    for segment in &loop_value.segments {
        let ProfileSegment::Line { start, end } = segment else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!("Feature `{feature_id}` offset requires a polygon profile"),
            )
            .feature(feature_id));
        };
        let d = unit2([end[0] - start[0], end[1] - start[1]]);
        if (end[0] - start[0]).abs() + (end[1] - start[1]).abs() <= 1.0e-12 {
            return Err(WorkerError::new(
                "OFFSET_COLLAPSES",
                format!("Feature `{feature_id}` offset encountered a zero-length segment"),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
        starts.push(*start);
        directions.push(d);
        normals.push(left_normal(d));
    }
    let mut start_points = vec![[0.0; 2]; count];
    let mut end_points = vec![[0.0; 2]; count];
    let mut arcs: Vec<Option<ProfileSegment>> = vec![None; count];
    for index in 0..count {
        let previous = (index + count - 1) % count;
        let point = starts[index];
        let d_prev = directions[previous];
        let d_curr = directions[index];
        let n_prev = normals[previous];
        let n_curr = normals[index];
        let a = [point[0] + inward * n_prev[0], point[1] + inward * n_prev[1]];
        let b = [point[0] + inward * n_curr[0], point[1] + inward * n_curr[1]];
        let cross = d_prev[0] * d_curr[1] - d_prev[1] * d_curr[0];
        let dotv = d_prev[0] * d_curr[0] + d_prev[1] * d_curr[1];
        let turn = cross.atan2(dotv);
        let need_arc = (turn > 1.0e-9 && inward < 0.0) || (turn < -1.0e-9 && inward > 0.0);
        if need_arc {
            end_points[previous] = a;
            start_points[index] = b;
            let radius = inward.abs();
            let dir_vec = if inward > 0.0 {
                n_prev
            } else {
                [-n_prev[0], -n_prev[1]]
            };
            let start_angle = dir_vec[1].atan2(dir_vec[0]);
            arcs[index] = Some(ProfileSegment::Arc {
                center: point,
                radius,
                start_angle,
                sweep: turn,
                start: a,
                end: b,
            });
        } else if turn.abs() > 1.0e-9 {
            if cross.abs() <= 1.0e-12 {
                return Err(WorkerError::new(
                    "OFFSET_COLLAPSES",
                    format!("Feature `{feature_id}` offset cannot resolve a degenerate corner"),
                )
                .feature(feature_id)
                .with_param("distance"));
            }
            let diff = [b[0] - a[0], b[1] - a[1]];
            let s = (diff[0] * d_curr[1] - diff[1] * d_curr[0]) / cross;
            let miter = [a[0] + s * d_prev[0], a[1] + s * d_prev[1]];
            end_points[previous] = miter;
            start_points[index] = miter;
        } else {
            let joint = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
            end_points[previous] = joint;
            start_points[index] = joint;
        }
    }
    let mut segments = Vec::new();
    for index in 0..count {
        let start = start_points[index];
        let end = end_points[index];
        let forward = (end[0] - start[0]) * directions[index][0]
            + (end[1] - start[1]) * directions[index][1];
        if forward < -1.0e-9 {
            let code = if distance > 0.0 {
                "OFFSET_SELF_INTERSECTION"
            } else {
                "OFFSET_COLLAPSES"
            };
            return Err(WorkerError::new(
                code,
                format!("Feature `{feature_id}` offset distance={distance} mm causes wall reversal"),
            )
            .feature(feature_id)
            .with_param("distance"));
        }
        if forward > 1.0e-9 {
            segments.push(ProfileSegment::Line { start, end });
        }
        let next = (index + 1) % count;
        if let Some(arc) = &arcs[next] {
            segments.push(arc.clone());
        }
    }
    if segments.len() < 3 {
        return Err(WorkerError::new(
            "OFFSET_COLLAPSES",
            format!("Feature `{feature_id}` offset collapsed the profile"),
        )
        .feature(feature_id)
        .with_param("distance"));
    }
    let result = ProfileLoop { segments };
    if loop_self_intersects_bvh(&result) {
        let code = if distance > 0.0 {
            "OFFSET_SELF_INTERSECTION"
        } else {
            "OFFSET_COLLAPSES"
        };
        return Err(WorkerError::new(
            code,
            format!("Feature `{feature_id}` offset distance={distance} mm self-intersects"),
        )
        .feature(feature_id)
        .with_param("distance"));
    }
    Ok(result)
}

fn inner_loop_self_intersects_bvh(loop_value: &ProfileLoop) -> bool {
    loop_self_intersects_bvh(loop_value)
}

fn offset_arc_profile_inward(
    loop_value: &ProfileLoop,
    distance: f64,
    feature_id: &str,
) -> Result<ProfileLoop, WorkerError> {
    let mut surviving: Vec<(ProfileSegment, Option<[f64; 2]>)> =
        Vec::with_capacity(loop_value.segments.len());
    for segment in &loop_value.segments {
        match segment {
            ProfileSegment::Line { start, end } => {
                let d = unit2([end[0] - start[0], end[1] - start[1]]);
                let n = left_normal(d);
                surviving.push((
                    ProfileSegment::Line {
                        start: [start[0] + distance * n[0], start[1] + distance * n[1]],
                        end: [end[0] + distance * n[0], end[1] + distance * n[1]],
                    },
                    Some(d),
                ));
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
                if !(new_radius.is_finite() && new_radius > 1.0e-9) {
                    continue;
                }
                let angle_end = start_angle + sweep;
                let start = [
                    center[0] + new_radius * start_angle.cos(),
                    center[1] + new_radius * start_angle.sin(),
                ];
                let end = [
                    center[0] + new_radius * angle_end.cos(),
                    center[1] + new_radius * angle_end.sin(),
                ];
                surviving.push((
                    ProfileSegment::Arc {
                        center: *center,
                        radius: new_radius,
                        start_angle: *start_angle,
                        sweep: *sweep,
                        start,
                        end,
                    },
                    None,
                ));
            }
        }
    }
    if surviving.is_empty() {
        return Err(offset_failure(
            feature_id,
            format!("shell thickness={distance} mm collapses all arc segments"),
        ));
    }
    if surviving.len() == 1 {
        if surviving[0].0.is_full_circle() {
            let mut seg = surviving.into_iter().next().unwrap().0;
            let e = seg.end();
            let s = seg.start();
            let joint = [0.5 * (e[0] + s[0]), 0.5 * (e[1] + s[1])];
            match &mut seg {
                ProfileSegment::Line { start, end } => {
                    *start = joint;
                    *end = joint;
                }
                ProfileSegment::Arc { start, end, .. } => {
                    *start = joint;
                    *end = joint;
                }
            }
            return Ok(ProfileLoop {
                segments: vec![seg],
            });
        }
        return Err(offset_failure(
            feature_id,
            "shell offset collapsed the profile",
        ));
    }
    let count = surviving.len();
    for index in 0..count {
        let previous = (index + count - 1) % count;
        let e = surviving[previous].0.end();
        let s = surviving[index].0.start();
        let gap = ((e[0] - s[0]).powi(2) + (e[1] - s[1]).powi(2)).sqrt();
        let joint = if gap <= 1.0e-6 {
            [0.5 * (e[0] + s[0]), 0.5 * (e[1] + s[1])]
        } else if let (
            ProfileSegment::Line { start: p1, .. },
            Some(d1),
            ProfileSegment::Line { start: p2, .. },
            Some(d2),
        ) = (
            &surviving[previous].0,
            surviving[previous].1,
            &surviving[index].0,
            surviving[index].1,
        ) {
            let cross = d1[0] * d2[1] - d1[1] * d2[0];
            if cross.abs() <= 1.0e-12 {
                return Err(offset_failure(
                    feature_id,
                    "shell offset cannot resolve collinear segments after arc collapse",
                ));
            }
            let diff = [p2[0] - p1[0], p2[1] - p1[1]];
            let t = (diff[0] * d2[1] - diff[1] * d2[0]) / cross;
            [p1[0] + t * d1[0], p1[1] + t * d1[1]]
        } else {
            return Err(offset_failure(
                feature_id,
                "shell offset requires tangent-connected line/arc profile junctions",
            ));
        };
        match &mut surviving[previous].0 {
            ProfileSegment::Line { end, .. } => *end = joint,
            ProfileSegment::Arc { end, .. } => *end = joint,
        }
        match &mut surviving[index].0 {
            ProfileSegment::Line { start, .. } => *start = joint,
            ProfileSegment::Arc { start, .. } => *start = joint,
        }
    }
    let mut segments = Vec::with_capacity(surviving.len());
    for (segment, orig_dir) in surviving {
        if let (ProfileSegment::Line { start, end }, Some(d)) = (&segment, orig_dir) {
            let forward = (end[0] - start[0]) * d[0] + (end[1] - start[1]) * d[1];
            if forward <= 1.0e-9 {
                return Err(offset_failure(
                    feature_id,
                    format!("shell thickness={distance} mm collapses a profile wall"),
                ));
            }
        }
        segments.push(segment);
    }
    if segments.len() < 3 {
        return Err(offset_failure(
            feature_id,
            "shell offset collapsed the profile",
        ));
    }
    Ok(ProfileLoop { segments })
}

fn offset_profile_inward_raw(
    profile: &Profile,
    distance: f64,
    feature_id: &str,
) -> Result<Profile, WorkerError> {
    if !profile.holes.is_empty() {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` (shell) cannot offset an extruded profile with inner holes by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    let all_lines = profile
        .outer
        .segments
        .iter()
        .all(|segment| matches!(segment, ProfileSegment::Line { .. }));
    let inner_loop = if all_lines {
        offset_polygon_inward(&profile.outer, distance, feature_id)?
    } else {
        offset_arc_profile_inward(&profile.outer, distance, feature_id)?
    };
    if inner_loop_self_intersects_bvh(&inner_loop) {
        return Err(offset_failure(
            feature_id,
            format!("shell thickness={distance} mm causes inner profile faces to cross"),
        ));
    }
    let inner = Profile {
        outer: inner_loop,
        holes: Vec::new(),
    };
    if !(inner.area().is_finite() && inner.area() > 1.0e-9) {
        return Err(offset_failure(
            feature_id,
            format!("shell thickness={distance} mm collapses the profile cavity"),
        ));
    }
    Ok(inner)
}

fn measure_min_profile_wall(profile: &Profile, upper_bound: f64, feature_id: &str) -> f64 {
    let mut lo = 0.0;
    let mut hi = upper_bound.max(0.0);
    for _ in 0..48 {
        let mid = 0.5 * (lo + hi);
        if mid <= 1.0e-12 || offset_profile_inward_raw(profile, mid, feature_id).is_ok() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

fn offset_profile_inward(
    profile: &Profile,
    distance: f64,
    height_wall: f64,
    feature_id: &str,
    faces_selector: &str,
) -> Result<Profile, WorkerError> {
    if !profile.holes.is_empty() {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` (shell) cannot offset an extruded profile with inner holes by the candidate kernel"
            ),
        )
        .feature(feature_id));
    }
    match offset_profile_inward_raw(profile, distance, feature_id) {
        Ok(inner) => Ok(inner),
        Err(_) => {
            let profile_wall = measure_min_profile_wall(profile, distance, feature_id);
            let min_wall = height_wall.min(profile_wall);
            Err(shell_collapse_error(
                feature_id,
                distance,
                faces_selector,
                min_wall,
            ))
        }
    }
}

fn selector_openings(
    thickness: f64,
    faces_selector: &str,
    feature_id: &str,
) -> Result<(bool, bool), WorkerError> {
    if !thickness.is_finite() || thickness <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "thickness",
            shell_failure(
                feature_id,
                "shell",
                &format!("thickness={thickness}, faces={faces_selector:?}"),
                format!("shell thickness must be positive and finite; thickness={thickness}"),
            ),
        )
        .feature(feature_id)
        .with_param("thickness"));
    }
    match faces_selector {
        "top" => Ok((true, false)),
        "bottom" => Ok((false, true)),
        "both" | "top_bottom" => Ok((true, true)),
        "all" => Err(shell_prism_error(
            feature_id,
            format!(
                "shell could not be built for thickness={thickness} mm with faces=all; opening every face is not supported"
            ),
        )),
        other => Err(WorkerError::invalid_parameter(
            "faces",
            shell_failure(
                feature_id,
                "shell",
                &format!("thickness={thickness}, faces={faces_selector:?}"),
                format!("unsupported shell face selector `{other}`"),
            ),
        )
        .feature(feature_id)
        .with_param("faces")),
    }
}

impl ShellPrismShape {
    pub fn new(
        base_profile: Profile,
        origin: [f64; 3],
        height: f64,
        thickness: f64,
        faces_selector: &str,
        base_feature_id: &str,
        shell_id: &str,
        base_kind: ShellPrismBaseKind,
        finish_id: Option<String>,
    ) -> Result<Self, WorkerError> {
        let (opening_top, opening_bottom) =
            selector_openings(thickness, faces_selector, shell_id)?;
        let z0 = origin[2];
        let z1 = z0 + height;
        let iz0 = if opening_bottom { z0 } else { z0 + thickness };
        let iz1 = if opening_top { z1 } else { z1 - thickness };
        let height_wall = if !opening_top && !opening_bottom {
            height * 0.5
        } else {
            height
        };
        if !(height.is_finite() && height > 0.0) || iz1 - iz0 <= TOL_MM {
            let profile_wall = measure_min_profile_wall(&base_profile, thickness, shell_id);
            let min_wall = height_wall.min(profile_wall);
            return Err(shell_collapse_error(
                shell_id,
                thickness,
                faces_selector,
                min_wall,
            ));
        }
        let inner_profile = offset_profile_inward(
            &base_profile,
            thickness,
            height_wall,
            shell_id,
            faces_selector,
        )?;
        let outer = ExtrudeShape::new(
            base_profile,
            [origin[0], origin[1], z0],
            Axis::Z,
            height,
            false,
            base_feature_id,
        );
        let inner = ExtrudeShape::new(
            inner_profile,
            [origin[0], origin[1], iz0],
            Axis::Z,
            iz1 - iz0,
            false,
            shell_id,
        );
        let mut faces = Vec::new();
        for index in 0..outer.profile.segment_count() {
            faces.push(ShellPrismFaceKind::OuterSide(index));
        }
        for index in 0..inner.profile.segment_count() {
            faces.push(ShellPrismFaceKind::InnerSide(index));
        }
        if opening_bottom {
            faces.push(ShellPrismFaceKind::BottomRim);
        } else {
            faces.push(ShellPrismFaceKind::OuterBottom);
            faces.push(ShellPrismFaceKind::InnerFloor);
        }
        if opening_top {
            faces.push(ShellPrismFaceKind::TopRim);
        } else {
            faces.push(ShellPrismFaceKind::OuterTop);
            faces.push(ShellPrismFaceKind::InnerCeiling);
        }
        let mut edges = outer.edge_geometries();
        edges.extend(inner.edge_geometries());
        let outer_mass = outer.mass_properties();
        let inner_mass = inner.mass_properties();
        let mass = subtract_mass(outer_mass, inner_mass);
        let mut shape = Self {
            feature_id: base_feature_id.to_owned(),
            shell_id: shell_id.to_owned(),
            base_feature_id: base_feature_id.to_owned(),
            base_kind,
            finish_id,
            thickness,
            opening_top,
            opening_bottom,
            outer,
            inner,
            faces,
            edges,
            mass,
        };
        let area: f64 = (0..shape.faces.len())
            .map(|index| shape.face_info(index).area)
            .sum();
        shape.mass.area = area;
        Ok(shape)
    }

    pub fn from_cylinder(
        cylinder: &crate::primitives::CylinderShape,
        thickness: f64,
        faces_selector: &str,
        shell_id: &str,
    ) -> Result<Self, WorkerError> {
        if cylinder.axis != Axis::Z {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{shell_id}` (shell) currently supports only z-axis cylinders by the candidate kernel"
                ),
            )
            .feature(shell_id));
        }
        if thickness >= cylinder.radius - TOL_MM {
            return Err(WorkerError::new(
                "SHELL_THICKNESS_COLLAPSES",
                shell_failure(
                    shell_id,
                    "shell",
                    &format!("thickness={thickness}, faces={faces_selector:?}"),
                    format!(
                        "shell could not be built: thickness={thickness} mm; minimum wall supported by the part is {} mm; no thinner wall was substituted",
                        cylinder.radius
                    ),
                ),
            )
            .feature(shell_id)
            .with_param("thickness"));
        }
        let circle = |radius: f64| ProfileLoop {
            segments: vec![ProfileSegment::Arc {
                center: [0.0, 0.0],
                radius,
                start_angle: 0.0,
                sweep: 2.0 * PI,
                start: [radius, 0.0],
                end: [radius, 0.0],
            }],
        };
        let profile = Profile {
            outer: circle(cylinder.radius),
            holes: Vec::new(),
        };
        Self::new(
            profile,
            cylinder.base,
            cylinder.height,
            thickness,
            faces_selector,
            &cylinder.feature_id,
            shell_id,
            ShellPrismBaseKind::Cylinder,
            None,
        )
    }

    pub fn from_extrude(
        extrude: &ExtrudeShape,
        thickness: f64,
        faces_selector: &str,
        shell_id: &str,
        base_kind: ShellPrismBaseKind,
        finish_id: Option<String>,
    ) -> Result<Self, WorkerError> {
        if extrude.axis != Axis::Z {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{shell_id}` (shell) currently supports only z-axis extrusions by the candidate kernel"
                ),
            )
            .feature(shell_id));
        }
        let z0 = extrude.at[2] + extrude.start_offset;
        let origin = [extrude.at[0], extrude.at[1], z0];
        Self::new(
            extrude.profile.clone(),
            origin,
            extrude.height,
            thickness,
            faces_selector,
            &extrude.feature_id,
            shell_id,
            base_kind,
            finish_id,
        )
    }

    pub fn feature_id(&self) -> &str {
        &self.feature_id
    }

    pub fn shell_id(&self) -> &str {
        &self.shell_id
    }

    pub fn fingerprint(&self) -> String {
        sha256_hex_str(
            &json!({
                "kind": "shell_prism",
                "base_feature": self.base_feature_id,
                "base_kind": format!("{:?}", self.base_kind),
                "finish": self.finish_id,
                "shell": self.shell_id,
                "thickness": self.thickness,
                "opening_top": self.opening_top,
                "opening_bottom": self.opening_bottom,
                "outer": self.outer.fingerprint(),
                "inner": self.inner.fingerprint(),
            })
            .to_string(),
        )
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
        self.outer.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    fn cap_info(extrude: &ExtrudeShape, top: bool, normal: [f64; 3]) -> FaceInfo {
        let (_, _, _) = extrude.frame();
        let (s0, s1) = extrude.s_range();
        let s = if top { s1 } else { s0 };
        let centroid = extrude.profile.centroid();
        FaceInfo {
            surface_type: "PLANE",
            type_code: SURFACE_PLANE,
            area: extrude.profile.area(),
            perimeter: extrude.profile.perimeter(),
            curved_perimeter: extrude.profile.curved_perimeter(),
            center: extrude.map_point(centroid, s),
            normal: Some(normal),
            radius: None,
            bottom_radius: None,
            top_radius: None,
        }
    }

    fn rim_info(&self, top: bool) -> FaceInfo {
        let (s_outer, z) = if top {
            (self.outer.s_range().1, self.outer.at[2] + self.outer.height)
        } else {
            (self.outer.s_range().0, self.outer.at[2])
        };
        let _ = s_outer;
        let outer_area = self.outer.profile.area();
        let inner_area = self.inner.profile.area();
        let area = outer_area - inner_area;
        let outer_centroid = self.outer.profile.centroid();
        let inner_centroid = self.inner.profile.centroid();
        let center = if area.abs() > 1.0e-15 {
            [
                (outer_area * outer_centroid[0] - inner_area * inner_centroid[0]) / area
                    + self.outer.at[0],
                (outer_area * outer_centroid[1] - inner_area * inner_centroid[1]) / area
                    + self.outer.at[1],
                z,
            ]
        } else {
            [self.outer.at[0], self.outer.at[1], z]
        };
        FaceInfo {
            surface_type: "PLANE",
            type_code: SURFACE_PLANE,
            area,
            perimeter: self.outer.profile.perimeter() + self.inner.profile.perimeter(),
            curved_perimeter: self.outer.profile.curved_perimeter()
                + self.inner.profile.curved_perimeter(),
            center,
            normal: Some(if top { [0.0, 0.0, 1.0] } else { [0.0, 0.0, -1.0] }),
            radius: None,
            bottom_radius: None,
            top_radius: None,
        }
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        match self.faces[index] {
            ShellPrismFaceKind::OuterSide(segment) => self.outer.face_info(2 + segment),
            ShellPrismFaceKind::InnerSide(segment) => {
                let mut info = self.inner.face_info(2 + segment);
                if let Some(normal) = info.normal {
                    info.normal = Some(scale(normal, -1.0));
                }
                info
            }
            ShellPrismFaceKind::OuterBottom => Self::cap_info(&self.outer, false, [0.0, 0.0, -1.0]),
            ShellPrismFaceKind::InnerFloor => Self::cap_info(&self.inner, false, [0.0, 0.0, 1.0]),
            ShellPrismFaceKind::OuterTop => Self::cap_info(&self.outer, true, [0.0, 0.0, 1.0]),
            ShellPrismFaceKind::InnerCeiling => {
                Self::cap_info(&self.inner, true, [0.0, 0.0, -1.0])
            }
            ShellPrismFaceKind::TopRim => self.rim_info(true),
            ShellPrismFaceKind::BottomRim => self.rim_info(false),
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let geometry = &self.edges[index];
        EdgeInfo {
            curve_type: geometry.curve_type(),
            type_code: geometry.type_code(),
            length: geometry.length(),
            center: geometry.center(),
            radius: geometry.radius(),
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        match self.faces[index] {
            ShellPrismFaceKind::OuterSide(segment) => {
                self.outer.face_rotated_bounds(2 + segment, rotation)
            }
            ShellPrismFaceKind::InnerSide(segment) => {
                self.inner.face_rotated_bounds(2 + segment, rotation)
            }
            ShellPrismFaceKind::OuterBottom | ShellPrismFaceKind::BottomRim => {
                self.outer.face_rotated_bounds(0, rotation)
            }
            ShellPrismFaceKind::OuterTop | ShellPrismFaceKind::TopRim => {
                self.outer.face_rotated_bounds(1, rotation)
            }
            ShellPrismFaceKind::InnerFloor => self.inner.face_rotated_bounds(0, rotation),
            ShellPrismFaceKind::InnerCeiling => self.inner.face_rotated_bounds(1, rotation),
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.edges[index].rotated_bounds(rotation)
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.edges.get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.edges.get(index)? {
            EdgeGeometry3D::Arc {
                center, radius, ..
            } => Some((*center, *radius, Axis::Z)),
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.edges.get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.outer.supports_local(direction)
    }

    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        let n_outer = self.outer.profile.outer.segments.len();
        let n_inner = self.inner.profile.outer.segments.len();
        let bottom_start = n_outer + n_inner;
        let top_start = bottom_start + if self.opening_bottom { 1 } else { 2 };
        let outer_bottom_face = bottom_start;
        let inner_bottom_face = if self.opening_bottom {
            bottom_start
        } else {
            bottom_start + 1
        };
        let outer_top_face = top_start;
        let inner_top_face = if self.opening_top {
            top_start
        } else {
            top_start + 1
        };

        let mut incidence = Vec::with_capacity(self.edges.len());
        for segment in 0..n_outer {
            incidence.push(vec![segment, outer_bottom_face]);
            incidence.push(vec![segment, outer_top_face]);
        }
        if !(n_outer == 1 && self.outer.profile.outer.segments[0].is_full_circle()) {
            for segment in 0..n_outer {
                let prev = (segment + n_outer - 1) % n_outer;
                incidence.push(vec![prev, segment]);
            }
        }
        for segment in 0..n_inner {
            incidence.push(vec![n_outer + segment, inner_bottom_face]);
            incidence.push(vec![n_outer + segment, inner_top_face]);
        }
        if !(n_inner == 1 && self.inner.profile.outer.segments[0].is_full_circle()) {
            for segment in 0..n_inner {
                let prev = (segment + n_inner - 1) % n_inner;
                incidence.push(vec![n_outer + prev, n_outer + segment]);
            }
        }
        incidence
    }

    fn push_axis_role(
        roles: &mut Vec<(String, usize)>,
        base: &str,
        normal: [f64; 3],
        face: usize,
    ) {
        if normal[0] > 0.999 {
            roles.push((format!("{base}/x_max"), face));
        } else if normal[0] < -0.999 {
            roles.push((format!("{base}/x_min"), face));
        } else if normal[1] > 0.999 {
            roles.push((format!("{base}/y_max"), face));
        } else if normal[1] < -0.999 {
            roles.push((format!("{base}/y_min"), face));
        }
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let base = self.base_feature_id.clone();
        let shell = self.shell_id.clone();
        let mut roles = Vec::new();
        for (face, kind) in self.faces.iter().enumerate() {
            match kind {
                ShellPrismFaceKind::OuterSide(segment) => {
                    roles.push((format!("{shell}/outer"), face));
                    let is_arc = self
                        .outer
                        .profile
                        .outer
                        .segments
                        .get(*segment)
                        .is_some_and(ProfileSegment::is_arc);
                    match self.base_kind {
                        ShellPrismBaseKind::Box => {
                            let info = self.outer.face_info(2 + segment);
                            if let Some(normal) = info.normal {
                                Self::push_axis_role(&mut roles, &base, normal, face);
                            }
                        }
                        ShellPrismBaseKind::Cylinder => {
                            if is_arc {
                                roles.push((format!("{base}/side"), face));
                            }
                        }
                        ShellPrismBaseKind::Extrude => {
                            roles.push((format!("{base}/side"), face));
                        }
                    }
                    if is_arc
                        && matches!(self.base_kind, ShellPrismBaseKind::Box)
                        && let Some(finish) = &self.finish_id
                    {
                        roles.push((format!("{finish}/surface"), face));
                    }
                }
                ShellPrismFaceKind::InnerSide(_) => {
                    roles.push((format!("{shell}/inner"), face));
                    roles.push((format!("{shell}/surface"), face));
                }
                ShellPrismFaceKind::InnerFloor => {
                    roles.push((format!("{shell}/inner"), face));
                    roles.push((format!("{shell}/surface"), face));
                    roles.push((format!("{shell}/floor"), face));
                }
                ShellPrismFaceKind::OuterBottom | ShellPrismFaceKind::BottomRim => {
                    roles.push((format!("{shell}/outer"), face));
                    match self.base_kind {
                        ShellPrismBaseKind::Extrude => {
                            roles.push((format!("{base}/start"), face));
                        }
                        _ => {
                            roles.push((format!("{base}/bottom"), face));
                            roles.push(("bottom".to_owned(), face));
                        }
                    }
                }
                ShellPrismFaceKind::OuterTop | ShellPrismFaceKind::TopRim => {
                    roles.push((format!("{shell}/outer"), face));
                    match self.base_kind {
                        ShellPrismBaseKind::Extrude => {
                            roles.push((format!("{base}/end"), face));
                        }
                        _ => {
                            roles.push((format!("{base}/top"), face));
                            roles.push(("top".to_owned(), face));
                        }
                    }
                }
                ShellPrismFaceKind::InnerCeiling => {
                    roles.push((format!("{shell}/inner"), face));
                    roles.push((format!("{shell}/surface"), face));
                }
            }
        }
        roles
    }
}

fn quantize(point: [f64; 3]) -> [i64; 3] {
    [
        (point[0] * 1e7).round() as i64,
        (point[1] * 1e7).round() as i64,
        (point[2] * 1e7).round() as i64,
    ]
}

