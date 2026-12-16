//! Analytic feature boxes: counterbore, countersink, pocket and offset.
//! Each shape keeps the base box and one machined feature with exact volume,
//! area, mass properties, faces, edges and named roles.
use crate::geometry::{Bounds, BoxShape, MassProperties, Mat3, add, scale, sub};
use crate::primitives::{
    Axis, CURVE_CIRCLE, CURVE_LINE, ConeShape, CylinderShape, EdgeInfo, FaceInfo, HoleSpec,
    SURFACE_CONE, SURFACE_CYLINDER, SURFACE_PLANE, box_mass_properties, cone_mass_properties,
    cylinder_mass_properties, disk_bounds, parallel_axis_shift,
};
use serde_json::json;
use std::f64::consts::PI;

#[derive(Clone, Debug)]
pub enum FeatureBoxKind {
    Counterbore {
        radius: f64,
        depth: f64,
    },
    Countersink {
        radius: f64,
        angle_degrees: f64,
        depth: f64,
    },
    Pocket {
        size: [f64; 2],
        at: [f64; 2],
        depth: f64,
    },
    Offset {
        distance: f64,
    },
}

#[derive(Clone, Debug)]
pub struct FeatureBoxShape {
    pub base: BoxShape,
    pub feature_id: String,
    pub hole: Option<HoleSpec>,
    pub kind: FeatureBoxKind,
}

fn combine_mass(parts: &[(f64, MassProperties)]) -> MassProperties {
    let mut volume = 0.0;
    let mut moment = [0.0; 3];
    for (coefficient, mass) in parts {
        volume += coefficient * mass.volume;
        for axis in 0..3 {
            moment[axis] += coefficient * mass.volume * mass.centroid[axis];
        }
    }
    let centroid = if volume.abs() > 1.0e-15 {
        [moment[0] / volume, moment[1] / volume, moment[2] / volume]
    } else {
        [0.0; 3]
    };
    let mut inertia = [[0.0; 3]; 3];
    for (coefficient, mass) in parts {
        let shifted = parallel_axis_shift(mass.inertia, mass.volume, sub(mass.centroid, centroid));
        for row in 0..3 {
            for col in 0..3 {
                inertia[row][col] += coefficient * shifted[row][col];
            }
        }
    }
    MassProperties {
        volume,
        area: 0.0,
        centroid,
        inertia,
    }
}

fn box_support(shape: &BoxShape, direction: [f64; 3]) -> [f64; 3] {
    [
        if direction[0] >= 0.0 {
            shape.max[0]
        } else {
            shape.min[0]
        },
        if direction[1] >= 0.0 {
            shape.max[1]
        } else {
            shape.min[1]
        },
        if direction[2] >= 0.0 {
            shape.max[2]
        } else {
            shape.min[2]
        },
    ]
}

fn box_face_center(shape: &BoxShape, index: usize) -> [f64; 3] {
    let corners = shape.face_corners(index);
    [
        0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
        0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
        0.25 * (corners[0][2] + corners[1][2] + corners[2][2] + corners[3][2]),
    ]
}

fn box_face_info(shape: &BoxShape, index: usize) -> FaceInfo {
    FaceInfo {
        surface_type: "PLANE",
        type_code: SURFACE_PLANE,
        area: shape.face_areas()[index],
        perimeter: shape.face_perimeters()[index],
        curved_perimeter: 0.0,
        center: box_face_center(shape, index),
        normal: Some(BoxShape::face_normals()[index]),
        radius: None,
        bottom_radius: None,
        top_radius: None,
    }
}

fn hole_center_at(hole: &HoleSpec, base: &BoxShape, axial: f64) -> [f64; 3] {
    let mut point = hole.center_on_plane(base, false);
    point[hole.axis_index()] = axial;
    point
}

fn circle_info(center: [f64; 3], radius: f64) -> EdgeInfo {
    EdgeInfo {
        curve_type: "CIRCLE",
        type_code: CURVE_CIRCLE,
        length: 2.0 * PI * radius,
        center,
        radius: Some(radius),
    }
}

fn line_info(a: [f64; 3], b: [f64; 3]) -> EdgeInfo {
    EdgeInfo {
        curve_type: "LINE",
        type_code: CURVE_LINE,
        length: (0..3)
            .map(|index| (b[index] - a[index]).powi(2))
            .sum::<f64>()
            .sqrt(),
        center: scale(add(a, b), 0.5),
        radius: None,
    }
}

impl FeatureBoxShape {
    pub fn hole_ref(&self) -> Option<&HoleSpec> {
        self.hole.as_ref()
    }

    pub fn is_finish(&self) -> bool {
        matches!(self.kind, FeatureBoxKind::Offset { .. })
    }

    pub fn expanded_box(&self) -> Option<BoxShape> {
        if let FeatureBoxKind::Offset { distance } = self.kind {
            Some(BoxShape {
                min: [
                    self.base.min[0] - distance,
                    self.base.min[1] - distance,
                    self.base.min[2] - distance,
                ],
                max: [
                    self.base.max[0] + distance,
                    self.base.max[1] + distance,
                    self.base.max[2] + distance,
                ],
                feature_id: self.base.feature_id.clone(),
            })
        } else {
            None
        }
    }

    pub fn bounds(&self) -> Bounds {
        if let Some(expanded) = self.expanded_box() {
            Bounds::from_min_max(expanded.min, expanded.max)
        } else {
            Bounds::from_min_max(self.base.min, self.base.max)
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        if let Some(expanded) = self.expanded_box() {
            expanded.rotated_bounds(rotation)
        } else {
            self.base.rotated_bounds(rotation)
        }
    }

    fn hole_radius(&self) -> f64 {
        self.hole.as_ref().map(|hole| hole.radius).unwrap_or(0.0)
    }

    fn span(&self) -> f64 {
        self.hole
            .as_ref()
            .map(|hole| hole.span(&self.base))
            .unwrap_or(0.0)
    }

    pub fn feature_radii(&self) -> Vec<f64> {
        match &self.kind {
            FeatureBoxKind::Counterbore { radius, .. }
            | FeatureBoxKind::Countersink { radius, .. } => {
                vec![self.hole_radius(), *radius]
            }
            FeatureBoxKind::Pocket { .. } | FeatureBoxKind::Offset { .. } => Vec::new(),
        }
    }

    pub fn fastener_axis(&self) -> Option<([f64; 3], [f64; 3])> {
        let hole = self.hole.as_ref()?;
        Some((
            hole.center_on_plane(&self.base, false),
            hole.positive_axis().direction(),
        ))
    }

    pub fn fingerprint(&self) -> String {
        let canonical = match &self.kind {
            FeatureBoxKind::Counterbore { radius, depth } => json!({
                "kind": "box_counterbore",
                "min": self.base.min,
                "max": self.base.max,
                "hole": self.hole.as_ref().map(|hole| json!({
                    "axis": hole.axis.as_str(),
                    "at": hole.at,
                    "radius": hole.radius,
                })),
                "counterbore_radius": radius,
                "counterbore_depth": depth,
            }),
            FeatureBoxKind::Countersink {
                radius,
                angle_degrees,
                depth,
            } => json!({
                "kind": "box_countersink",
                "min": self.base.min,
                "max": self.base.max,
                "hole": self.hole.as_ref().map(|hole| json!({
                    "axis": hole.axis.as_str(),
                    "at": hole.at,
                    "radius": hole.radius,
                })),
                "countersink_radius": radius,
                "angle_degrees": angle_degrees,
                "countersink_depth": depth,
            }),
            FeatureBoxKind::Pocket { size, at, depth } => json!({
                "kind": "box_pocket",
                "min": self.base.min,
                "max": self.base.max,
                "size": size,
                "at": at,
                "depth": depth,
            }),
            FeatureBoxKind::Offset { distance } => json!({
                "kind": "box_offset",
                "min": self.base.min,
                "max": self.base.max,
                "distance": distance,
            }),
        };
        crate::geometry::sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn volume(&self) -> f64 {
        match &self.kind {
            FeatureBoxKind::Counterbore { radius, depth } => {
                let r = self.hole_radius();
                let span = self.span();
                self.base.volume() - PI * r * r * span - PI * (radius * radius - r * r) * depth
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                let r = self.hole_radius();
                let span = self.span();
                let additional = PI * depth / 3.0 * (radius * radius + radius * r - 2.0 * r * r);
                self.base.volume() - PI * r * r * span - additional
            }
            FeatureBoxKind::Pocket { size, depth, .. } => {
                self.base.volume() - size[0] * size[1] * depth
            }
            FeatureBoxKind::Offset { .. } => self.expanded_box().unwrap().volume(),
        }
    }

    pub fn area(&self) -> f64 {
        match &self.kind {
            FeatureBoxKind::Counterbore { radius, depth } => {
                let r = self.hole_radius();
                let span = self.span();
                self.base.area() - PI * radius * radius - PI * r * r
                    + 2.0 * PI * r * (span - depth)
                    + 2.0 * PI * radius * depth
                    + PI * (radius * radius - r * r)
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                let r = self.hole_radius();
                let span = self.span();
                let delta = radius - r;
                let slant = (depth * depth + delta * delta).sqrt();
                self.base.area() - PI * radius * radius - PI * r * r
                    + 2.0 * PI * r * (span - depth)
                    + PI * (r + radius) * slant
            }
            FeatureBoxKind::Pocket { size, depth, .. } => {
                self.base.area() + 2.0 * depth * (size[0] + size[1])
            }
            FeatureBoxKind::Offset { .. } => self.expanded_box().unwrap().area(),
        }
    }

    pub fn mass_properties(&self) -> MassProperties {
        match &self.kind {
            FeatureBoxKind::Counterbore { radius, depth } => {
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.positive_axis();
                let axis_index = hole.axis_index();
                let span = self.span();
                let r = hole.radius;
                let base_mass = self.base.mass_properties();
                let full_r = cylinder_mass_properties(
                    hole.center_on_plane(&self.base, false),
                    r,
                    span,
                    axis,
                );
                let floor_axial = self.base.max[axis_index] - depth;
                let floor_center = hole_center_at(hole, &self.base, floor_axial);
                let outer = cylinder_mass_properties(floor_center, *radius, *depth, axis);
                let inner = cylinder_mass_properties(floor_center, r, *depth, axis);
                let mut properties = combine_mass(&[
                    (1.0, base_mass),
                    (-1.0, full_r),
                    (-1.0, outer),
                    (1.0, inner),
                ]);
                properties.area = self.area();
                properties
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.positive_axis();
                let axis_index = hole.axis_index();
                let span = self.span();
                let r = hole.radius;
                let base_mass = self.base.mass_properties();
                let full_r = cylinder_mass_properties(
                    hole.center_on_plane(&self.base, false),
                    r,
                    span,
                    axis,
                );
                let junction_axial = self.base.max[axis_index] - depth;
                let junction = hole_center_at(hole, &self.base, junction_axial);
                let frustum = cone_mass_properties(junction, r, *radius, *depth, axis);
                let segment = cylinder_mass_properties(junction, r, *depth, axis);
                let mut properties = combine_mass(&[
                    (1.0, base_mass),
                    (-1.0, full_r),
                    (-1.0, frustum),
                    (1.0, segment),
                ]);
                properties.area = self.area();
                properties
            }
            FeatureBoxKind::Pocket { size, at, depth } => {
                let z_top = self.base.max[2];
                let z_floor = z_top - depth;
                let min = [at[0] - size[0] * 0.5, at[1] - size[1] * 0.5, z_floor];
                let max = [at[0] + size[0] * 0.5, at[1] + size[1] * 0.5, z_top];
                let prism = box_mass_properties(min, max);
                let mut properties =
                    combine_mass(&[(1.0, self.base.mass_properties()), (-1.0, prism)]);
                properties.area = self.area();
                properties
            }
            FeatureBoxKind::Offset { .. } => self.expanded_box().unwrap().mass_properties(),
        }
    }

    pub fn face_count(&self) -> usize {
        match self.kind {
            FeatureBoxKind::Counterbore { .. } => 9,
            FeatureBoxKind::Countersink { .. } => 8,
            FeatureBoxKind::Pocket { .. } => 11,
            FeatureBoxKind::Offset { .. } => 6,
        }
    }

    pub fn edge_count(&self) -> usize {
        match self.kind {
            FeatureBoxKind::Counterbore { .. } => 16,
            FeatureBoxKind::Countersink { .. } => 15,
            FeatureBoxKind::Pocket { .. } => 24,
            FeatureBoxKind::Offset { .. } => 12,
        }
    }

    fn pocket_rect(&self) -> (f64, f64, f64, f64, f64, f64) {
        let FeatureBoxKind::Pocket { size, at, depth } = &self.kind else {
            return (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        };
        let cx = at[0];
        let cy = at[1];
        let px0 = cx - size[0] * 0.5;
        let px1 = cx + size[0] * 0.5;
        let py0 = cy - size[1] * 0.5;
        let py1 = cy + size[1] * 0.5;
        let z_top = self.base.max[2];
        let z_floor = z_top - *depth;
        (px0, px1, py0, py1, z_floor, z_top)
    }

    pub(crate) fn pocket_edge_endpoints(&self, index: usize) -> ([f64; 3], [f64; 3]) {
        if index < 12 {
            return self.base.edge_endpoints(index);
        }
        let (px0, px1, py0, py1, z_floor, z_top) = self.pocket_rect();
        match index {
            12 => ([px0, py0, z_top], [px0, py1, z_top]),
            13 => ([px1, py0, z_top], [px1, py1, z_top]),
            14 => ([px0, py0, z_top], [px1, py0, z_top]),
            15 => ([px0, py1, z_top], [px1, py1, z_top]),
            16 => ([px0, py0, z_floor], [px0, py1, z_floor]),
            17 => ([px1, py0, z_floor], [px1, py1, z_floor]),
            18 => ([px0, py0, z_floor], [px1, py0, z_floor]),
            19 => ([px0, py1, z_floor], [px1, py1, z_floor]),
            20 => ([px0, py0, z_floor], [px0, py0, z_top]),
            21 => ([px1, py0, z_floor], [px1, py0, z_top]),
            22 => ([px1, py1, z_floor], [px1, py1, z_top]),
            _ => ([px0, py1, z_floor], [px0, py1, z_top]),
        }
    }

    fn pocket_face_corners(&self, index: usize) -> Option<[[f64; 3]; 4]> {
        let (px0, px1, py0, py1, z_floor, z_top) = self.pocket_rect();
        let corners = match index {
            6 => [
                [px0, py0, z_floor],
                [px1, py0, z_floor],
                [px1, py1, z_floor],
                [px0, py1, z_floor],
            ],
            7 => [
                [px0, py0, z_floor],
                [px0, py1, z_floor],
                [px0, py1, z_top],
                [px0, py0, z_top],
            ],
            8 => [
                [px1, py0, z_floor],
                [px1, py1, z_floor],
                [px1, py1, z_top],
                [px1, py0, z_top],
            ],
            9 => [
                [px0, py0, z_floor],
                [px1, py0, z_floor],
                [px1, py0, z_top],
                [px0, py0, z_top],
            ],
            10 => [
                [px0, py1, z_floor],
                [px1, py1, z_floor],
                [px1, py1, z_top],
                [px0, py1, z_top],
            ],
            _ => return None,
        };
        Some(corners)
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        match &self.kind {
            FeatureBoxKind::Offset { .. } => box_face_info(&self.expanded_box().unwrap(), index),
            FeatureBoxKind::Pocket { size, at, depth } => {
                if index < 4 {
                    return box_face_info(&self.base, index);
                }
                let (px0, px1, py0, py1, z_floor, z_top) = self.pocket_rect();
                match index {
                    4 => box_face_info(&self.base, 4),
                    5 => {
                        let rect_area = self.base.face_areas()[5];
                        let hole_area = size[0] * size[1];
                        let area = rect_area - hole_area;
                        let mut center = box_face_center(&self.base, 5);
                        let hole_center = [at[0], at[1], z_top];
                        for axis in 0..3 {
                            center[axis] =
                                (rect_area * center[axis] - hole_area * hole_center[axis]) / area;
                        }
                        FaceInfo {
                            surface_type: "PLANE",
                            type_code: SURFACE_PLANE,
                            area,
                            perimeter: self.base.face_perimeters()[5] + 2.0 * (size[0] + size[1]),
                            curved_perimeter: 0.0,
                            center,
                            normal: Some([0.0, 0.0, 1.0]),
                            radius: None,
                            bottom_radius: None,
                            top_radius: None,
                        }
                    }
                    6 => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: size[0] * size[1],
                        perimeter: 2.0 * (size[0] + size[1]),
                        curved_perimeter: 0.0,
                        center: [at[0], at[1], z_floor],
                        normal: Some([0.0, 0.0, 1.0]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                    7 => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: *depth * size[1],
                        perimeter: 2.0 * (*depth + size[1]),
                        curved_perimeter: 0.0,
                        center: [px0, at[1], 0.5 * (z_floor + z_top)],
                        normal: Some([1.0, 0.0, 0.0]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                    8 => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: *depth * size[1],
                        perimeter: 2.0 * (*depth + size[1]),
                        curved_perimeter: 0.0,
                        center: [px1, at[1], 0.5 * (z_floor + z_top)],
                        normal: Some([-1.0, 0.0, 0.0]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                    9 => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: *depth * size[0],
                        perimeter: 2.0 * (*depth + size[0]),
                        curved_perimeter: 0.0,
                        center: [at[0], py0, 0.5 * (z_floor + z_top)],
                        normal: Some([0.0, 1.0, 0.0]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                    _ => FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area: *depth * size[0],
                        perimeter: 2.0 * (*depth + size[0]),
                        curved_perimeter: 0.0,
                        center: [at[0], py1, 0.5 * (z_floor + z_top)],
                        normal: Some([0.0, -1.0, 0.0]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    },
                }
            }
            FeatureBoxKind::Counterbore { radius, depth } => {
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.axis_index();
                let top_face = 2 * axis + 1;
                let bottom_face = 2 * axis;
                let r = hole.radius;
                let span = self.span();
                if index < 6 {
                    let face_area = self.base.face_areas()[index];
                    let opening = if index == top_face {
                        Some(*radius)
                    } else if index == bottom_face {
                        Some(r)
                    } else {
                        None
                    };
                    let area = face_area - opening.map_or(0.0, |radius| PI * radius * radius);
                    let mut center = box_face_center(&self.base, index);
                    if let Some(opening_radius) = opening {
                        let disk_area = PI * opening_radius * opening_radius;
                        let hole_center = hole.center_on_plane(&self.base, index == top_face);
                        for coord in 0..3 {
                            center[coord] =
                                (face_area * center[coord] - disk_area * hole_center[coord]) / area;
                        }
                    }
                    let curved = opening.map_or(0.0, |radius| 2.0 * PI * radius);
                    return FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area,
                        perimeter: self.base.face_perimeters()[index] + curved,
                        curved_perimeter: curved,
                        center,
                        normal: Some(BoxShape::face_normals()[index]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    };
                }
                let positive = hole.positive_axis();
                let axis_index = hole.axis_index();
                match index {
                    6 => {
                        let height = span - depth;
                        let center = hole_center_at(
                            hole,
                            &self.base,
                            self.base.min[axis_index] + 0.5 * height,
                        );
                        FaceInfo {
                            surface_type: "CYLINDER",
                            type_code: SURFACE_CYLINDER,
                            area: 2.0 * PI * r * height,
                            perimeter: 4.0 * PI * r,
                            curved_perimeter: 4.0 * PI * r,
                            center,
                            normal: None,
                            radius: Some(r),
                            bottom_radius: None,
                            top_radius: None,
                        }
                    }
                    7 => {
                        let height = *depth;
                        let center = hole_center_at(
                            hole,
                            &self.base,
                            self.base.max[axis_index] - 0.5 * height,
                        );
                        FaceInfo {
                            surface_type: "CYLINDER",
                            type_code: SURFACE_CYLINDER,
                            area: 2.0 * PI * radius * height,
                            perimeter: 4.0 * PI * radius,
                            curved_perimeter: 4.0 * PI * radius,
                            center,
                            normal: None,
                            radius: Some(*radius),
                            bottom_radius: None,
                            top_radius: None,
                        }
                    }
                    _ => {
                        let axial = self.base.max[axis_index] - depth;
                        let center = hole_center_at(hole, &self.base, axial);
                        let area = PI * (radius * radius - r * r);
                        let curved = 2.0 * PI * (radius + r);
                        FaceInfo {
                            surface_type: "PLANE",
                            type_code: SURFACE_PLANE,
                            area,
                            perimeter: curved,
                            curved_perimeter: curved,
                            center,
                            normal: Some(positive.direction()),
                            radius: None,
                            bottom_radius: None,
                            top_radius: None,
                        }
                    }
                }
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.axis_index();
                let top_face = 2 * axis + 1;
                let bottom_face = 2 * axis;
                let r = hole.radius;
                let span = self.span();
                if index < 6 {
                    let face_area = self.base.face_areas()[index];
                    let opening = if index == top_face {
                        Some(*radius)
                    } else if index == bottom_face {
                        Some(r)
                    } else {
                        None
                    };
                    let area = face_area - opening.map_or(0.0, |radius| PI * radius * radius);
                    let mut center = box_face_center(&self.base, index);
                    if let Some(opening_radius) = opening {
                        let disk_area = PI * opening_radius * opening_radius;
                        let hole_center = hole.center_on_plane(&self.base, index == top_face);
                        for coord in 0..3 {
                            center[coord] =
                                (face_area * center[coord] - disk_area * hole_center[coord]) / area;
                        }
                    }
                    let curved = opening.map_or(0.0, |radius| 2.0 * PI * radius);
                    return FaceInfo {
                        surface_type: "PLANE",
                        type_code: SURFACE_PLANE,
                        area,
                        perimeter: self.base.face_perimeters()[index] + curved,
                        curved_perimeter: curved,
                        center,
                        normal: Some(BoxShape::face_normals()[index]),
                        radius: None,
                        bottom_radius: None,
                        top_radius: None,
                    };
                }
                let axis_index = hole.axis_index();
                match index {
                    6 => {
                        let height = span - depth;
                        let center = hole_center_at(
                            hole,
                            &self.base,
                            self.base.min[axis_index] + 0.5 * height,
                        );
                        FaceInfo {
                            surface_type: "CYLINDER",
                            type_code: SURFACE_CYLINDER,
                            area: 2.0 * PI * r * height,
                            perimeter: 4.0 * PI * r,
                            curved_perimeter: 4.0 * PI * r,
                            center,
                            normal: None,
                            radius: Some(r),
                            bottom_radius: None,
                            top_radius: None,
                        }
                    }
                    _ => {
                        let delta = radius - r;
                        let slant = (depth * depth + delta * delta).sqrt();
                        let junction_axial = self.base.max[axis_index] - depth;
                        let junction = hole_center_at(hole, &self.base, junction_axial);
                        let factor = (r + 2.0 * radius) / (3.0 * (r + radius));
                        let center = add(
                            junction,
                            scale(hole.positive_axis().direction(), depth * factor),
                        );
                        let perimeter = 2.0 * PI * (r + radius);
                        FaceInfo {
                            surface_type: "CONE",
                            type_code: SURFACE_CONE,
                            area: PI * (r + radius) * slant,
                            perimeter,
                            curved_perimeter: perimeter,
                            center,
                            normal: None,
                            radius: None,
                            bottom_radius: Some(r),
                            top_radius: Some(*radius),
                        }
                    }
                }
            }
        }
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        match &self.kind {
            FeatureBoxKind::Offset { .. } => {
                let expanded = self.expanded_box().unwrap();
                let (a, b) = expanded.edge_endpoints(index);
                line_info(a, b)
            }
            FeatureBoxKind::Pocket { .. } => {
                let (a, b) = self.pocket_edge_endpoints(index);
                line_info(a, b)
            }
            FeatureBoxKind::Counterbore { radius, depth } => {
                if index < 12 {
                    let (a, b) = self.base.edge_endpoints(index);
                    return line_info(a, b);
                }
                let hole = self.hole.as_ref().unwrap();
                let axis_index = hole.axis_index();
                let r = hole.radius;
                let floor_axial = self.base.max[axis_index] - depth;
                match index {
                    12 => circle_info(hole.center_on_plane(&self.base, false), r),
                    13 => circle_info(hole.center_on_plane(&self.base, true), *radius),
                    14 => circle_info(hole_center_at(hole, &self.base, floor_axial), *radius),
                    _ => circle_info(hole_center_at(hole, &self.base, floor_axial), r),
                }
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                if index < 12 {
                    let (a, b) = self.base.edge_endpoints(index);
                    return line_info(a, b);
                }
                let hole = self.hole.as_ref().unwrap();
                let axis_index = hole.axis_index();
                let r = hole.radius;
                let junction_axial = self.base.max[axis_index] - depth;
                match index {
                    12 => circle_info(hole.center_on_plane(&self.base, false), r),
                    13 => circle_info(hole.center_on_plane(&self.base, true), *radius),
                    _ => circle_info(hole_center_at(hole, &self.base, junction_axial), r),
                }
            }
        }
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        match &self.kind {
            FeatureBoxKind::Offset { .. } => {
                let expanded = self.expanded_box().unwrap();
                Bounds::from_points(
                    expanded
                        .face_corners(index)
                        .into_iter()
                        .map(|point| rotation.mul_vec(point)),
                )
            }
            FeatureBoxKind::Pocket { .. } => {
                if index < 6 {
                    return Bounds::from_points(
                        self.base
                            .face_corners(index)
                            .into_iter()
                            .map(|point| rotation.mul_vec(point)),
                    );
                }
                let corners = self.pocket_face_corners(index).unwrap();
                Bounds::from_points(corners.into_iter().map(|point| rotation.mul_vec(point)))
            }
            FeatureBoxKind::Counterbore { radius, depth } => {
                if index < 6 {
                    return Bounds::from_points(
                        self.base
                            .face_corners(index)
                            .into_iter()
                            .map(|point| rotation.mul_vec(point)),
                    );
                }
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.positive_axis();
                let axis_index = hole.axis_index();
                let r = hole.radius;
                let span = self.span();
                match index {
                    6 => CylinderShape::new(
                        hole.center_on_plane(&self.base, false),
                        r,
                        span - depth,
                        axis,
                        &self.feature_id,
                    )
                    .rotated_bounds(rotation),
                    7 => {
                        let floor_axial = self.base.max[axis_index] - depth;
                        CylinderShape::new(
                            hole_center_at(hole, &self.base, floor_axial),
                            *radius,
                            *depth,
                            axis,
                            &self.feature_id,
                        )
                        .rotated_bounds(rotation)
                    }
                    _ => {
                        let floor_axial = self.base.max[axis_index] - depth;
                        disk_bounds(
                            hole_center_at(hole, &self.base, floor_axial),
                            axis.direction(),
                            *radius,
                            rotation,
                        )
                    }
                }
            }
            FeatureBoxKind::Countersink { radius, depth, .. } => {
                if index < 6 {
                    return Bounds::from_points(
                        self.base
                            .face_corners(index)
                            .into_iter()
                            .map(|point| rotation.mul_vec(point)),
                    );
                }
                let hole = self.hole.as_ref().unwrap();
                let axis = hole.positive_axis();
                let axis_index = hole.axis_index();
                let r = hole.radius;
                let span = self.span();
                match index {
                    6 => CylinderShape::new(
                        hole.center_on_plane(&self.base, false),
                        r,
                        span - depth,
                        axis,
                        &self.feature_id,
                    )
                    .rotated_bounds(rotation),
                    _ => {
                        let junction_axial = self.base.max[axis_index] - depth;
                        ConeShape::new(
                            hole_center_at(hole, &self.base, junction_axial),
                            r,
                            *radius,
                            *depth,
                            axis,
                            &self.feature_id,
                        )
                        .rotated_bounds(rotation)
                    }
                }
            }
        }
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        match &self.kind {
            FeatureBoxKind::Offset { .. } => {
                let expanded = self.expanded_box().unwrap();
                let (a, b) = expanded.edge_endpoints(index);
                Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
            }
            FeatureBoxKind::Pocket { .. } => {
                let (a, b) = self.pocket_edge_endpoints(index);
                Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)])
            }
            FeatureBoxKind::Counterbore { .. } | FeatureBoxKind::Countersink { .. } => {
                if index < 12 {
                    let (a, b) = self.base.edge_endpoints(index);
                    return Bounds::from_points([rotation.mul_vec(a), rotation.mul_vec(b)]);
                }
                if let Some((center, radius, axis)) = self.edge_circle(index) {
                    disk_bounds(center, axis.direction(), radius, rotation)
                } else {
                    Bounds::from_min_max([0.0; 3], [0.0; 3])
                }
            }
        }
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match &self.kind {
            FeatureBoxKind::Offset { .. } | FeatureBoxKind::Pocket { .. } => None,
            FeatureBoxKind::Counterbore { .. } => {
                if index < 12 {
                    return None;
                }
                let info = self.edge_info(index);
                let hole = self.hole.as_ref().unwrap();
                let radius = info.radius?;
                Some((info.center, radius, hole.positive_axis()))
            }
            FeatureBoxKind::Countersink { .. } => {
                if index < 12 {
                    return None;
                }
                let info = self.edge_info(index);
                let hole = self.hole.as_ref().unwrap();
                let radius = info.radius?;
                Some((info.center, radius, hole.positive_axis()))
            }
        }
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match &self.kind {
            FeatureBoxKind::Offset { .. } => {
                Some(self.expanded_box().unwrap().edge_endpoints(index))
            }
            FeatureBoxKind::Pocket { .. } => Some(self.pocket_edge_endpoints(index)),
            FeatureBoxKind::Counterbore { .. } | FeatureBoxKind::Countersink { .. } => {
                if index < 12 {
                    Some(self.base.edge_endpoints(index))
                } else {
                    None
                }
            }
        }
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        if let Some(expanded) = self.expanded_box() {
            box_support(&expanded, direction)
        } else {
            box_support(&self.base, direction)
        }
    }

    fn base_roles(&self) -> Vec<(String, usize)> {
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
        roles
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = self.base_roles();
        match &self.kind {
            FeatureBoxKind::Counterbore { .. } => {
                roles.push((format!("{}/wall", self.feature_id), 6));
                roles.push((format!("{}/counterbore_wall", self.feature_id), 7));
                roles.push((format!("{}/top", self.feature_id), 5));
                roles.push((format!("{}/bottom", self.feature_id), 4));
            }
            FeatureBoxKind::Countersink { .. } => {
                roles.push((format!("{}/wall", self.feature_id), 6));
                roles.push((format!("{}/countersink", self.feature_id), 7));
                roles.push((format!("{}/top", self.feature_id), 5));
                roles.push((format!("{}/bottom", self.feature_id), 4));
            }
            FeatureBoxKind::Pocket { .. } => {
                roles.push((format!("{}/floor", self.feature_id), 6));
                for face in 7..=10 {
                    roles.push((format!("{}/wall", self.feature_id), face));
                }
                roles.push((format!("{}/top", self.feature_id), 5));
            }
            FeatureBoxKind::Offset { .. } => {
                for face in 0..6 {
                    roles.push((format!("{}/surface", self.feature_id), face));
                }
            }
        }
        roles
    }

    pub fn edge_face_incidence(&self) -> Vec<Vec<usize>> {
        vec![Vec::new(); self.edge_count()]
    }
}
