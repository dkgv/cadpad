//! Exact axis-aligned box booleans: union/add/fuse, cut, intersect and split.
//!
//! Each result is a compound of one or more solids. A solid is stored as a
//! set of disjoint grid cells and its boundary is published as exact planar
//! rectangles, with deterministic faces, edges, roles, mass properties and
//! watertight per-solid tessellation.
use crate::WorkerError;
use crate::compound::CompoundShape;
use crate::geometry::{
    Bounds, BoxShape, MassProperties, Mat3, add, cross, distance, dot, normalize, scale,
    sha256_hex, sha256_hex_str, sub,
};
use crate::imported::{ImportedFaceSpec, ImportedShape};
use crate::primitives::{
    CURVE_LINE, CylinderShape, EdgeInfo, FaceInfo, SURFACE_PLANE, Shape, box_mass_properties,
    parallel_axis_shift,
};
use crate::profile::ExtrudeShape;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::cmp::Ordering;

const EPS: f64 = 1e-9;

#[derive(Clone, Debug, PartialEq)]
pub struct BooleanCell {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl BooleanCell {
    fn volume(&self) -> f64 {
        (self.max[0] - self.min[0])
            * (self.max[1] - self.min[1])
            * (self.max[2] - self.min[2])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BooleanFace {
    pub axis: usize,
    pub positive: bool,
    pub plane: f64,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub rects: Vec<BooleanCell>,
    pub source: Option<usize>,
}

impl BooleanFace {
    pub fn normal(&self) -> [f64; 3] {
        let mut normal = [0.0; 3];
        normal[self.axis] = if self.positive { 1.0 } else { -1.0 };
        normal
    }

    fn basis(&self) -> (usize, usize) {
        match (self.axis, self.positive) {
            (0, true) => (1, 2),
            (0, false) => (2, 1),
            (1, true) => (2, 0),
            (1, false) => (0, 2),
            (2, true) => (0, 1),
            _ => (1, 0),
        }
    }

    fn point(&self, u_axis: usize, v_axis: usize, u: f64, v: f64) -> [f64; 3] {
        let mut point = [0.0; 3];
        point[self.axis] = self.plane;
        point[u_axis] = u;
        point[v_axis] = v;
        point
    }

    pub fn rect_corners(&self, rect: &BooleanCell) -> [[f64; 3]; 4] {
        let (u_axis, v_axis) = self.basis();
        let (u0, u1) = (rect.min[u_axis], rect.max[u_axis]);
        let (v0, v1) = (rect.min[v_axis], rect.max[v_axis]);
        let plane = rect.min[self.axis];
        let point = |u: f64, v: f64| {
            let mut value = [0.0; 3];
            value[self.axis] = plane;
            value[u_axis] = u;
            value[v_axis] = v;
            value
        };
        [
            point(u0, v0),
            point(u1, v0),
            point(u1, v1),
            point(u0, v1),
        ]
    }

    /// Counter-clockwise corners viewed from outside (cross product equals the
    /// outward normal). For merged faces this returns the bounding box corners;
    /// use `rect_corners` for the exact region.
    pub fn corners(&self) -> [[f64; 3]; 4] {
        let (u_axis, v_axis) = self.basis();
        let (u0, u1) = (self.min[u_axis], self.max[u_axis]);
        let (v0, v1) = (self.min[v_axis], self.max[v_axis]);
        [
            self.point(u_axis, v_axis, u0, v0),
            self.point(u_axis, v_axis, u1, v0),
            self.point(u_axis, v_axis, u1, v1),
            self.point(u_axis, v_axis, u0, v1),
        ]
    }

    fn rect_area(rect: &BooleanCell, u_axis: usize, v_axis: usize) -> f64 {
        (rect.max[u_axis] - rect.min[u_axis]) * (rect.max[v_axis] - rect.min[v_axis])
    }

    pub fn center(&self) -> [f64; 3] {
        if self.rects.is_empty() {
            return self.point(self.basis().0, self.basis().1, 0.5*(self.min[self.basis().0]+self.max[self.basis().0]), 0.5*(self.min[self.basis().1]+self.max[self.basis().1]));
        }
        let (u_axis, v_axis) = self.basis();
        let mut area = 0.0;
        let mut center = [0.0; 3];
        for rect in &self.rects {
            let rect_area = Self::rect_area(rect, u_axis, v_axis);
            if rect_area <= 0.0 {
                continue;
            }
            let mut rect_center = [0.0; 3];
            rect_center[self.axis] = rect.min[self.axis];
            rect_center[u_axis] = 0.5 * (rect.min[u_axis] + rect.max[u_axis]);
            rect_center[v_axis] = 0.5 * (rect.min[v_axis] + rect.max[v_axis]);
            area += rect_area;
            for axis in 0..3 {
                center[axis] += rect_center[axis] * rect_area;
            }
        }
        if area > 0.0 {
            for axis in 0..3 {
                center[axis] /= area;
            }
        }
        center
    }

    pub fn area(&self) -> f64 {
        let (u_axis, v_axis) = self.basis();
        self.rects
            .iter()
            .map(|rect| Self::rect_area(rect, u_axis, v_axis))
            .sum()
    }

    pub fn perimeter(&self) -> f64 {
        self.boundary_edges()
            .into_iter()
            .map(|(a, b)| distance(a, b))
            .sum()
    }

    fn boundary_edges(&self) -> Vec<([f64; 3], [f64; 3])> {
        let mut edges: BTreeMap<([i64; 3], [i64; 3]), ([f64; 3], [f64; 3])> =
            BTreeMap::new();
        for rect in &self.rects {
            let corners = self.rect_corners(rect);
            for index in 0..4 {
                let a = corners[index];
                let b = corners[(index + 1) % 4];
                let (ka, kb) = (quantize(a), quantize(b));
                let key = if ka <= kb { (ka, kb) } else { (kb, ka) };
                if edges.remove(&key).is_none() {
                    edges.insert(key, (a, b));
                }
            }
        }
        edges.into_values().collect()
    }
}

#[derive(Clone, Debug)]
pub struct BooleanOperand {
    pub feature_id: String,
    pub operation: String,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct BooleanBoxShape {
    pub solids: Vec<Vec<BooleanCell>>,
    pub faces: Vec<BooleanFace>,
    pub edges: Vec<([f64; 3], [f64; 3])>,
    pub operands: Vec<BooleanOperand>,
    pub roles: Vec<(String, usize)>,
    pub shell_count: usize,
}

impl BooleanBoxShape {
    pub fn from_box(base: &BoxShape) -> Self {
        let cell = BooleanCell {
            min: base.min,
            max: base.max,
        };
        let operands = vec![BooleanOperand {
            feature_id: base.feature_id.clone(),
            operation: "add".to_owned(),
            min: base.min,
            max: base.max,
        }];
        Self::from_solids(vec![vec![cell]], operands)
    }

    fn from_solids(mut solids: Vec<Vec<BooleanCell>>, operands: Vec<BooleanOperand>) -> Self {
        solids.retain(|solid| !solid.is_empty());
        for solid in &mut solids {
            solid.sort_by(compare_cells);
        }
        solids.sort_by(|a, b| compare_cell_lists(a, b));
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        let mut shell_count = 0;
        for solid in &solids {
            let solid_faces = merged_solid_faces(solid, &operands);
            shell_count += solid_shell_count(&solid_faces);
            edges.extend(unique_solid_edges(&solid_faces));
            faces.extend(solid_faces);
        }
        let roles = compute_roles(&faces, &operands);
        Self {
            solids,
            faces,
            edges,
            operands,
            roles,
            shell_count,
        }
    }

    pub fn apply(
        &self,
        tool: &BoxShape,
        operation: &str,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        let mut cells = Vec::new();
        for solid in &self.solids {
            cells.extend(solid.iter().cloned());
        }
        let grid = Grid::new(&cells, tool.min, tool.max);
        let mut tool_cells = BTreeSet::new();
        grid.insert_box(tool.min, tool.max, &mut tool_cells);

        let mut operands = self.operands.clone();
        operands.push(BooleanOperand {
            feature_id: feature_id.to_owned(),
            operation: operation.to_owned(),
            min: tool.min,
            max: tool.max,
        });

        let mut result_solids: Vec<Vec<BooleanCell>> = Vec::new();
        match operation {
            "add" | "fuse" => {
                let mut occupied = tool_cells.clone();
                for solid in &self.solids {
                    grid.insert_cells(solid, &mut occupied);
                }
                result_solids = grid.components(occupied);
            }
            "cut" => {
                for solid in &self.solids {
                    let mut occupied = BTreeSet::new();
                    grid.insert_cells(solid, &mut occupied);
                    for cell in &tool_cells {
                        occupied.remove(cell);
                    }
                    result_solids.extend(grid.components(occupied));
                }
            }
            "intersect" => {
                for solid in &self.solids {
                    let mut occupied = BTreeSet::new();
                    grid.insert_cells(solid, &mut occupied);
                    occupied.retain(|cell| tool_cells.contains(cell));
                    result_solids.extend(grid.components(occupied));
                }
            }
            "split" => {
                let tool_min = [tool.min[0], tool.min[1], tool.min[2]];
                let tool_max = [tool.max[0], tool.max[1], tool.max[2]];
                for solid in &self.solids {
                    let mut occupied = BTreeSet::new();
                    grid.insert_cells(solid, &mut occupied);
                    result_solids.extend(grid.split_fragments(occupied, tool_min, tool_max));
                }
            }
            _ => {
                return Err(WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{feature_id}` operation `{operation}` is not supported for box booleans"
                    ),
                )
                .feature(feature_id));
            }
        }
        if result_solids.is_empty()
            || result_solids
                .iter()
                .all(|solid| solid.iter().map(BooleanCell::volume).sum::<f64>() <= 1e-12)
        {
            return Err(WorkerError::new(
                "BUILD_FAILED",
                format!(
                    "Feature `{feature_id}` operation `{operation}` produces an empty solid"
                ),
            )
            .feature(feature_id));
        }
        Ok(Self::from_solids(result_solids, operands))
    }

    /// Cut a union of axis-aligned tool cells from the solid. Used by
    /// rectilinear extrude cuts whose profile decomposes into grid cells.
    pub(crate) fn cut_cells(
        &self,
        tool_cells: &[BooleanCell],
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if tool_cells.is_empty() {
            return Err(WorkerError::new(
                "BOOLEAN_EMPTY",
                format!("Feature `{feature_id}` cut produces an empty tool"),
            )
            .feature(feature_id));
        }
        let mut cells = Vec::new();
        for solid in &self.solids {
            cells.extend(solid.iter().cloned());
        }
        let grid = Grid::new_with_tools(&cells, tool_cells);
        let mut tool_set = BTreeSet::new();
        for tool in tool_cells {
            grid.insert_box(tool.min, tool.max, &mut tool_set);
        }
        let mut tool_min = tool_cells[0].min;
        let mut tool_max = tool_cells[0].max;
        for tool in tool_cells.iter().skip(1) {
            for axis in 0..3 {
                tool_min[axis] = tool_min[axis].min(tool.min[axis]);
                tool_max[axis] = tool_max[axis].max(tool.max[axis]);
            }
        }
        let mut operands = self.operands.clone();
        operands.push(BooleanOperand {
            feature_id: feature_id.to_owned(),
            operation: "cut".to_owned(),
            min: tool_min,
            max: tool_max,
        });
        let mut result_solids: Vec<Vec<BooleanCell>> = Vec::new();
        for solid in &self.solids {
            let mut occupied = BTreeSet::new();
            grid.insert_cells(solid, &mut occupied);
            for cell in &tool_set {
                occupied.remove(cell);
            }
            result_solids.extend(grid.components(occupied));
        }
        if result_solids.is_empty()
            || result_solids
                .iter()
                .all(|solid| solid.iter().map(BooleanCell::volume).sum::<f64>() <= 1e-12)
        {
            return Err(WorkerError::new(
                "BUILD_FAILED",
                format!("Feature `{feature_id}` operation `cut` produces an empty solid"),
            )
            .feature(feature_id));
        }
        Ok(Self::from_solids(result_solids, operands))
    }

    pub fn feature_id(&self) -> &str {
        self.operands
            .first()
            .map(|operand| operand.feature_id.as_str())
            .unwrap_or("?")
    }

    pub fn solid_count(&self) -> usize {
        self.solids.len()
    }

    pub fn shell_count(&self) -> usize {
        self.shell_count
    }

    pub fn volume(&self) -> f64 {
        self.solids
            .iter()
            .flat_map(|solid| solid.iter())
            .map(BooleanCell::volume)
            .sum()
    }

    pub fn area(&self) -> f64 {
        self.faces.iter().map(BooleanFace::area).sum()
    }

    pub fn bounds(&self) -> Bounds {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for solid in &self.solids {
            for cell in solid {
                for axis in 0..3 {
                    min[axis] = min[axis].min(cell.min[axis]);
                    max[axis] = max[axis].max(cell.max[axis]);
                }
            }
        }
        Bounds::from_min_max(min, max)
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for solid in &self.solids {
            for cell in solid {
                for ix in 0..2 {
                    for iy in 0..2 {
                        for iz in 0..2 {
                            let point = [
                                if ix == 0 { cell.min[0] } else { cell.max[0] },
                                if iy == 0 { cell.min[1] } else { cell.max[1] },
                                if iz == 0 { cell.min[2] } else { cell.max[2] },
                            ];
                            let rotated = rotation.mul_vec(point);
                            for axis in 0..3 {
                                min[axis] = min[axis].min(rotated[axis]);
                                max[axis] = max[axis].max(rotated[axis]);
                            }
                        }
                    }
                }
            }
        }
        Bounds::from_min_max(min, max)
    }

    pub fn mass_properties(&self) -> MassProperties {
        let mut volume = 0.0;
        let mut moment = [0.0; 3];
        for solid in &self.solids {
            for cell in solid {
                let mass = box_mass_properties(cell.min, cell.max);
                volume += mass.volume;
                for axis in 0..3 {
                    moment[axis] += mass.volume * mass.centroid[axis];
                }
            }
        }
        let centroid = if volume.abs() > 1e-15 {
            [moment[0] / volume, moment[1] / volume, moment[2] / volume]
        } else {
            [0.0; 3]
        };
        let mut inertia = [[0.0; 3]; 3];
        for solid in &self.solids {
            for cell in solid {
                let mass = box_mass_properties(cell.min, cell.max);
                let shifted = parallel_axis_shift(
                    mass.inertia,
                    mass.volume,
                    sub(mass.centroid, centroid),
                );
                for row in 0..3 {
                    for col in 0..3 {
                        inertia[row][col] += shifted[row][col];
                    }
                }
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
        let solids: Vec<Vec<serde_json::Value>> = self
            .solids
            .iter()
            .map(|solid| {
                solid
                    .iter()
                    .map(|cell| json!({"min": cell.min, "max": cell.max}))
                    .collect()
            })
            .collect();
        let canonical = json!({"kind": "box_boolean", "solids": solids});
        sha256_hex(canonical.to_string().as_bytes())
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
            area: face.area(),
            perimeter: face.perimeter(),
            curved_perimeter: 0.0,
            center: face.center(),
            normal: Some(face.normal()),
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
        let mut points = Vec::new();
        for rect in &face.rects {
            for corner in face.rect_corners(rect) {
                points.push(rotation.mul_vec(corner));
            }
        }
        if points.is_empty() {
            for corner in face.corners() {
                points.push(rotation.mul_vec(corner));
            }
        }
        Bounds::from_points(points)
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
        for solid in &self.solids {
            for cell in solid {
                let point = [
                    if direction[0] >= 0.0 {
                        cell.max[0]
                    } else {
                        cell.min[0]
                    },
                    if direction[1] >= 0.0 {
                        cell.max[1]
                    } else {
                        cell.min[1]
                    },
                    if direction[2] >= 0.0 {
                        cell.max[2]
                    } else {
                        cell.min[2]
                    },
                ];
                let value = dot(direction, point);
                if value > best_value {
                    best_value = value;
                    best = point;
                }
            }
        }
        best
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        self.roles.clone()
    }
}

fn compare_cells(a: &BooleanCell, b: &BooleanCell) -> Ordering {
    for axis in 0..3 {
        let order = a.min[axis]
            .partial_cmp(&b.min[axis])
            .unwrap_or(Ordering::Equal);
        if order != Ordering::Equal {
            return order;
        }
    }
    for axis in 0..3 {
        let order = a.max[axis]
            .partial_cmp(&b.max[axis])
            .unwrap_or(Ordering::Equal);
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

fn compare_cell_lists(a: &[BooleanCell], b: &[BooleanCell]) -> Ordering {
    for (left, right) in a.iter().zip(b.iter()) {
        let order = compare_cells(left, right);
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

fn unique_coords(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut out: Vec<f64> = Vec::new();
    for value in values {
        if !value.is_finite() {
            continue;
        }
        if out
            .last()
            .is_none_or(|last| (value - last).abs() > EPS)
        {
            out.push(value);
        }
    }
    out
}

fn coord_index(coords: &[f64], value: f64) -> usize {
    let index = coords.partition_point(|coordinate| *coordinate < value);
    if index == 0 {
        0
    } else if index >= coords.len() {
        coords.len() - 1
    } else if (coords[index] - value).abs() <= (value - coords[index - 1]).abs() {
        index
    } else {
        index - 1
    }
}

struct Grid {
    coords: [Vec<f64>; 3],
}

impl Grid {
    fn new(cells: &[BooleanCell], tool_min: [f64; 3], tool_max: [f64; 3]) -> Self {
        let tool = BooleanCell {
            min: tool_min,
            max: tool_max,
        };
        Self::new_with_tools(cells, &[tool])
    }

    fn new_with_tools(cells: &[BooleanCell], tools: &[BooleanCell]) -> Self {
        let mut values: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for cell in cells.iter().chain(tools.iter()) {
            for axis in 0..3 {
                values[axis].push(cell.min[axis]);
                values[axis].push(cell.max[axis]);
            }
        }
        let coords = values.map(unique_coords);
        Self { coords }
    }

    fn index(&self, axis: usize, value: f64) -> usize {
        coord_index(&self.coords[axis], value)
    }

    fn insert_box(&self, min: [f64; 3], max: [f64; 3], out: &mut BTreeSet<[usize; 3]>) {
        let start = [self.index(0, min[0]), self.index(1, min[1]), self.index(2, min[2])];
        let end = [self.index(0, max[0]), self.index(1, max[1]), self.index(2, max[2])];
        if start[0] >= end[0] || start[1] >= end[1] || start[2] >= end[2] {
            return;
        }
        for ix in start[0]..end[0] {
            for iy in start[1]..end[1] {
                for iz in start[2]..end[2] {
                    out.insert([ix, iy, iz]);
                }
            }
        }
    }

    fn insert_cells(&self, cells: &[BooleanCell], out: &mut BTreeSet<[usize; 3]>) {
        for cell in cells {
            self.insert_box(cell.min, cell.max, out);
        }
    }

    fn cell(&self, index: [usize; 3]) -> BooleanCell {
        BooleanCell {
            min: [
                self.coords[0][index[0]],
                self.coords[1][index[1]],
                self.coords[2][index[2]],
            ],
            max: [
                self.coords[0][index[0] + 1],
                self.coords[1][index[1] + 1],
                self.coords[2][index[2] + 1],
            ],
        }
    }

    fn components(&self, occupied: BTreeSet<[usize; 3]>) -> Vec<Vec<BooleanCell>> {
        let mut remaining = occupied;
        let mut solids = Vec::new();
        while let Some(&seed) = remaining.iter().next() {
            remaining.remove(&seed);
            let mut stack = vec![seed];
            let mut members = Vec::new();
            while let Some(current) = stack.pop() {
                members.push(current);
                for axis in 0..3 {
                    for delta in [-1i64, 1] {
                        let mut neighbor = current;
                        let next = neighbor[axis] as i64 + delta;
                        if next < 0 {
                            continue;
                        }
                        neighbor[axis] = next as usize;
                        if remaining.remove(&neighbor) {
                            stack.push(neighbor);
                        }
                    }
                }
            }
            members.sort_unstable();
            let cells = members
                .into_iter()
                .map(|index| self.cell(index))
                .collect::<Vec<_>>();
            solids.push(cells);
        }
        solids
    }

    fn split_fragments(
        &self,
        occupied: BTreeSet<[usize; 3]>,
        tool_min: [f64; 3],
        tool_max: [f64; 3],
    ) -> Vec<Vec<BooleanCell>> {
        let low = [
            self.index(0, tool_min[0]),
            self.index(1, tool_min[1]),
            self.index(2, tool_min[2]),
        ];
        let high = [
            self.index(0, tool_max[0]),
            self.index(1, tool_max[1]),
            self.index(2, tool_max[2]),
        ];
        let mut groups: BTreeMap<[u8; 3], BTreeSet<[usize; 3]>> = BTreeMap::new();
        for index in occupied {
            let mut slab = [0u8; 3];
            for axis in 0..3 {
                slab[axis] = if index[axis] < low[axis] {
                    0
                } else if index[axis] >= high[axis] {
                    2
                } else {
                    1
                };
            }
            groups.entry(slab).or_default().insert(index);
        }
        let mut result = Vec::new();
        for group in groups.into_values() {
            result.extend(self.components(group));
        }
        result
    }
}

fn quantize_scalar(value: f64) -> i64 {
    (value * 1e7).round() as i64
}

fn face_basis(axis: usize, positive: bool) -> (usize, usize) {
    match (axis, positive) {
        (0, true) => (1, 2),
        (0, false) => (2, 1),
        (1, true) => (2, 0),
        (1, false) => (0, 2),
        (2, true) => (0, 1),
        _ => (1, 0),
    }
}

fn match_face_source(
    rect: &BooleanCell,
    axis: usize,
    positive: bool,
    operands: &[BooleanOperand],
) -> Option<usize> {
    let plane = rect.min[axis];
    let mut additive = None;
    let mut any = None;
    for (index, operand) in operands.iter().enumerate() {
        let is_min = (plane - operand.min[axis]).abs() <= 1e-7;
        let is_max = (plane - operand.max[axis]).abs() <= 1e-7;
        if !is_min && !is_max {
            continue;
        }
        let mut overlaps = true;
        for other in 0..3 {
            if other == axis {
                continue;
            }
            let overlap = rect.max[other].min(operand.max[other])
                - rect.min[other].max(operand.min[other]);
            if overlap <= 1e-7 {
                overlaps = false;
                break;
            }
        }
        if !overlaps {
            continue;
        }
        let sign_matches = (is_max && positive) || (is_min && !positive);
        if additive.is_none()
            && matches!(operand.operation.as_str(), "add" | "fuse")
            && sign_matches
        {
            additive = Some(index);
        }
        if any.is_none() {
            any = Some(index);
        }
    }
    additive.or(any)
}

fn rect_approx_equal(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9
}

fn rects_adjacent(a: &BooleanCell, b: &BooleanCell, u_axis: usize, v_axis: usize) -> bool {
    let (au0, au1) = (a.min[u_axis], a.max[u_axis]);
    let (av0, av1) = (a.min[v_axis], a.max[v_axis]);
    let (bu0, bu1) = (b.min[u_axis], b.max[u_axis]);
    let (bv0, bv1) = (b.min[v_axis], b.max[v_axis]);
    let same_v = rect_approx_equal(av0, bv0) && rect_approx_equal(av1, bv1);
    if same_v {
        let touches = rect_approx_equal(au1, bu0) || rect_approx_equal(bu1, au0);
        let overlap = av1.min(bv1) - av0.max(bv0);
        if touches && overlap > 1e-9 {
            return true;
        }
    }
    let same_u = rect_approx_equal(au0, bu0) && rect_approx_equal(au1, bu1);
    if same_u {
        let touches = rect_approx_equal(av1, bv0) || rect_approx_equal(bv1, av0);
        let overlap = au1.min(bu1) - au0.max(bu0);
        if touches && overlap > 1e-9 {
            return true;
        }
    }
    false
}

fn connected_rect_components(
    mut rects: Vec<BooleanCell>,
    axis: usize,
    positive: bool,
) -> Vec<Vec<BooleanCell>> {
    rects.sort_by(compare_cells);
    let (u_axis, v_axis) = face_basis(axis, positive);
    let mut visited = vec![false; rects.len()];
    let mut components = Vec::new();
    for start in 0..rects.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![start];
        let mut members = Vec::new();
        while let Some(current) = stack.pop() {
            members.push(current);
            for candidate in 0..rects.len() {
                if visited[candidate] {
                    continue;
                }
                if rects_adjacent(&rects[current], &rects[candidate], u_axis, v_axis) {
                    visited[candidate] = true;
                    stack.push(candidate);
                }
            }
        }
        let mut component: Vec<BooleanCell> =
            members.into_iter().map(|index| rects[index].clone()).collect();
        component.sort_by(compare_cells);
        components.push(component);
    }
    components.sort_by(|a, b| compare_cell_lists(a, b));
    components
}

fn merged_solid_faces(cells: &[BooleanCell], operands: &[BooleanOperand]) -> Vec<BooleanFace> {
    if cells.is_empty() {
        return Vec::new();
    }
    let mut values: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for cell in cells {
        for axis in 0..3 {
            values[axis].push(cell.min[axis]);
            values[axis].push(cell.max[axis]);
        }
    }
    let coords = values.map(unique_coords);
    let dims = [
        coords[0].len().saturating_sub(1),
        coords[1].len().saturating_sub(1),
        coords[2].len().saturating_sub(1),
    ];
    let mut occupied = BTreeSet::new();
    let grid = Grid { coords };
    grid.insert_cells(cells, &mut occupied);
    let is_occupied = |index: [i64; 3]| -> bool {
        if index.iter().any(|value| *value < 0) {
            return false;
        }
        let index = [index[0] as usize, index[1] as usize, index[2] as usize];
        if index[0] >= dims[0] || index[1] >= dims[1] || index[2] >= dims[2] {
            return false;
        }
        occupied.contains(&index)
    };
    let mut faces = Vec::new();
    let members: Vec<[usize; 3]> = occupied.iter().copied().collect();
    for axis in 0..3 {
        for positive in [false, true] {
            let mut groups: BTreeMap<(i64, usize), Vec<BooleanCell>> = BTreeMap::new();
            for &member in &members {
                let neighbor_delta = if positive { 1i64 } else { -1 };
                let mut neighbor = [member[0] as i64, member[1] as i64, member[2] as i64];
                neighbor[axis] += neighbor_delta;
                if is_occupied(neighbor) {
                    continue;
                }
                let cell = grid.cell(member);
                let plane = if positive { cell.max[axis] } else { cell.min[axis] };
                let mut min = cell.min;
                let mut max = cell.max;
                min[axis] = plane;
                max[axis] = plane;
                let rect = BooleanCell { min, max };
                let source = match_face_source(&rect, axis, positive, operands);
                let key = (quantize_scalar(plane), source.unwrap_or(usize::MAX));
                groups.entry(key).or_default().push(rect);
            }
            for ((_, source_key), rects) in groups {
                let source = (source_key != usize::MAX).then_some(source_key);
                for component in connected_rect_components(rects, axis, positive) {
                    let mut min = [f64::INFINITY; 3];
                    let mut max = [f64::NEG_INFINITY; 3];
                    for rect in &component {
                        for index in 0..3 {
                            min[index] = min[index].min(rect.min[index]);
                            max[index] = max[index].max(rect.max[index]);
                        }
                    }
                    faces.push(BooleanFace {
                        axis,
                        positive,
                        plane: min[axis],
                        min,
                        max,
                        rects: component,
                        source,
                    });
                }
            }
        }
    }
    faces
}

fn quantize(point: [f64; 3]) -> [i64; 3] {
    [
        (point[0] * 1e7).round() as i64,
        (point[1] * 1e7).round() as i64,
        (point[2] * 1e7).round() as i64,
    ]
}

fn unique_solid_edges(faces: &[BooleanFace]) -> Vec<([f64; 3], [f64; 3])> {
    let mut edges: BTreeMap<([i64; 3], [i64; 3]), ([f64; 3], [f64; 3])> = BTreeMap::new();
    for face in faces {
        for (a, b) in face.boundary_edges() {
            let (ka, kb) = (quantize(a), quantize(b));
            let (key, endpoints) = if ka <= kb {
                ((ka, kb), (a, b))
            } else {
                ((kb, ka), (b, a))
            };
            edges.entry(key).or_insert(endpoints);
        }
    }
    edges.into_values().collect()
}

fn find_root(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

fn union_roots(parent: &mut [usize], a: usize, b: usize) {
    let ra = find_root(parent, a);
    let rb = find_root(parent, b);
    if ra != rb {
        parent[rb] = ra;
    }
}

fn solid_shell_count(faces: &[BooleanFace]) -> usize {
    if faces.is_empty() {
        return 0;
    }
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    let mut edge_first: BTreeMap<([i64; 3], [i64; 3]), usize> = BTreeMap::new();
    for (index, face) in faces.iter().enumerate() {
        for (a, b) in face.boundary_edges() {
            let (ka, kb) = (quantize(a), quantize(b));
            let key = if ka <= kb { (ka, kb) } else { (kb, ka) };
            if let Some(&other) = edge_first.get(&key) {
                union_roots(&mut parent, index, other);
            } else {
                edge_first.insert(key, index);
            }
        }
    }
    let mut roots = BTreeSet::new();
    for index in 0..faces.len() {
        roots.insert(find_root(&mut parent, index));
    }
    roots.len()
}

fn axis_role(axis: usize, positive: bool) -> &'static str {
    match (axis, positive) {
        (0, true) => "x_max",
        (0, false) => "x_min",
        (1, true) => "y_max",
        (1, false) => "y_min",
        (2, true) => "top",
        _ => "bottom",
    }
}

fn compute_roles(
    faces: &[BooleanFace],
    operands: &[BooleanOperand],
) -> Vec<(String, usize)> {
    let fallback = operands
        .last()
        .map(|operand| operand.feature_id.clone())
        .unwrap_or_else(|| "?".to_owned());
    let mut roles = Vec::new();
    for (index, face) in faces.iter().enumerate() {
        let mut matched = false;
        if let Some(source) = face.source
            && let Some(operand) = operands.get(source)
            && matches!(operand.operation.as_str(), "add" | "fuse")
        {
            let role = axis_role(face.axis, face.positive);
            roles.push((format!("{}/{role}", operand.feature_id), index));
            if role == "top" || role == "bottom" {
                roles.push((role.to_owned(), index));
            }
            matched = true;
        }
        if !matched {
            roles.push((format!("{fallback}/surface"), index));
        }
    }
    roles
}

/// Plane `dot(normal, p) = offset` with unit normal.
#[derive(Clone, Copy, Debug)]
pub struct SplitPlane {
    pub normal: [f64; 3],
    pub offset: f64,
}

impl SplitPlane {
    pub fn from_normal_offset(normal: [f64; 3], offset: f64) -> Option<Self> {
        let norm = dot(normal, normal).sqrt();
        if !norm.is_finite() || norm <= 1.0e-12 || !offset.is_finite() {
            return None;
        }
        Some(Self {
            normal: scale(normal, 1.0 / norm),
            offset: offset / norm,
        })
    }

    pub fn from_axis_offset(axis: usize, offset: f64) -> Self {
        let mut normal = [0.0; 3];
        normal[axis] = 1.0;
        Self { normal, offset }
    }
}

/// Returns an orthonormal basis `(u, v)` in the plane perpendicular to `normal`.
pub fn plane_basis(normal: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let seed = if normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = normalize(cross(seed, normal));
    let v = normalize(cross(normal, u));
    (u, v)
}

/// Split `shape` by an axis-aligned `BoxShape` cutter.
///
/// For box targets, uses exact `BooleanBoxShape` grid splitting. For non-box
/// targets, splits along each face plane of `tool` that strictly slices the
/// target's bounding box.
pub fn split_shape_by_box_tool(
    shape: &Shape,
    tool: &BoxShape,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    match shape {
        Shape::Box(base) => BooleanBoxShape::from_box(base)
            .apply(tool, "split", feature_id)
            .map(Shape::BooleanBox),
        Shape::BooleanBox(boolean) => boolean
            .apply(tool, "split", feature_id)
            .map(Shape::BooleanBox),
        _ => {
            let bounds = shape.bounds();
            let mut planes = Vec::new();
            for axis in 0..3 {
                let overlaps_other = (0..3).filter(|&other| other != axis).all(|other| {
                    tool.min[other] < bounds.max[other] - 1.0e-7
                        && tool.max[other] > bounds.min[other] + 1.0e-7
                });
                if !overlaps_other {
                    continue;
                }
                for candidate in [tool.min[axis], tool.max[axis]] {
                    if candidate > bounds.min[axis] + 1.0e-7
                        && candidate < bounds.max[axis] - 1.0e-7
                    {
                        planes.push(SplitPlane::from_axis_offset(axis, candidate));
                    }
                }
            }
            if planes.is_empty() {
                return Ok(shape.clone());
            }
            let mut current = shape.clone();
            for plane in planes {
                current = split_shape_by_plane(&current, plane, feature_id)?;
            }
            Ok(current)
        }
    }
}

/// Split `shape` by a plane `dot(plane.normal, p) = plane.offset`.
///
/// Uses exact analytic splitting for axis-aligned boxes, perpendicular
/// cylinders, and perpendicular extrudes; falls back to watertight mesh
/// plane-clipping for spheres, revolves, cones, angled cuts, and general solids.
pub fn split_shape_by_plane(
    shape: &Shape,
    plane: SplitPlane,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    match shape {
        Shape::Compound(compound) if compound.cuts.is_empty() => {
            let mut pieces = Vec::new();
            for sub_shape in &compound.shapes {
                match split_shape_by_plane(sub_shape, plane, feature_id)? {
                    Shape::Compound(sub_comp) if sub_comp.cuts.is_empty() => {
                        pieces.extend(sub_comp.shapes);
                    }
                    other => pieces.push(other),
                }
            }
            if pieces.len() == 1 {
                Ok(pieces.into_iter().next().unwrap())
            } else {
                Ok(Shape::Compound(CompoundShape::new(pieces)))
            }
        }
        Shape::Box(base) => {
            if let Some((axis, coord)) = axis_aligned_plane(&plane) {
                let bounds = Bounds::from_min_max(base.min, base.max);
                return split_box_by_axis_plane(
                    BooleanBoxShape::from_box(base),
                    bounds,
                    axis,
                    coord,
                    feature_id,
                );
            }
            split_shape_by_plane_mesh(shape, plane, feature_id)
        }
        Shape::BooleanBox(boolean) => {
            if let Some((axis, coord)) = axis_aligned_plane(&plane) {
                return split_box_by_axis_plane(
                    boolean.clone(),
                    boolean.bounds(),
                    axis,
                    coord,
                    feature_id,
                );
            }
            split_shape_by_plane_mesh(shape, plane, feature_id)
        }
        Shape::Cylinder(cyl) => {
            let d = cyl.axis.direction();
            let alignment = dot(plane.normal, d);
            if alignment.abs() > 1.0 - 1.0e-7 {
                let coord = plane.offset * alignment.signum();
                let t_min = dot(cyl.base, d);
                let t_max = t_min + cyl.height;
                if coord > t_min + 1.0e-7 && coord < t_max - 1.0e-7 {
                    let h1 = coord - t_min;
                    let h2 = t_max - coord;
                    let c1 = CylinderShape::new(cyl.base, cyl.radius, h1, cyl.axis, &cyl.feature_id);
                    let c2 = CylinderShape::new(
                        add(cyl.base, scale(d, h1)),
                        cyl.radius,
                        h2,
                        cyl.axis,
                        &cyl.feature_id,
                    );
                    return Ok(Shape::Compound(CompoundShape::new(vec![
                        Shape::Cylinder(c1),
                        Shape::Cylinder(c2),
                    ])));
                }
                return Ok(shape.clone());
            }
            split_shape_by_plane_mesh(shape, plane, feature_id)
        }
        Shape::Extrude(ext) => {
            let d = ext.axis.direction();
            let alignment = dot(plane.normal, d);
            if alignment.abs() > 1.0 - 1.0e-7 {
                let coord = plane.offset * alignment.signum();
                let t_min = dot(ext.at, d) + ext.start_offset;
                let t_max = t_min + ext.height;
                if coord > t_min + 1.0e-7 && coord < t_max - 1.0e-7 {
                    let h1 = coord - t_min;
                    let h2 = t_max - coord;
                    let e1 = ExtrudeShape {
                        profile: ext.profile.clone(),
                        at: ext.at,
                        axis: ext.axis,
                        height: h1,
                        start_offset: ext.start_offset,
                        feature_id: ext.feature_id.clone(),
                    };
                    let e2 = ExtrudeShape {
                        profile: ext.profile.clone(),
                        at: ext.at,
                        axis: ext.axis,
                        height: h2,
                        start_offset: ext.start_offset + h1,
                        feature_id: ext.feature_id.clone(),
                    };
                    return Ok(Shape::Compound(CompoundShape::new(vec![
                        Shape::Extrude(e1),
                        Shape::Extrude(e2),
                    ])));
                }
                return Ok(shape.clone());
            }
            split_shape_by_plane_mesh(shape, plane, feature_id)
        }
        _ => split_shape_by_plane_mesh(shape, plane, feature_id),
    }
}

fn axis_aligned_plane(plane: &SplitPlane) -> Option<(usize, f64)> {
    for axis in 0..3 {
        if plane.normal[axis].abs() > 1.0 - 1.0e-7 {
            return Some((axis, plane.offset * plane.normal[axis].signum()));
        }
    }
    None
}

fn split_box_by_axis_plane(
    boolean: BooleanBoxShape,
    bounds: Bounds,
    axis: usize,
    coord: f64,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    if coord <= bounds.min[axis] + 1.0e-7 || coord >= bounds.max[axis] - 1.0e-7 {
        return Ok(Shape::BooleanBox(boolean));
    }
    let mut min = [
        bounds.min[0] - 1.0,
        bounds.min[1] - 1.0,
        bounds.min[2] - 1.0,
    ];
    let max = [
        bounds.max[0] + 1.0,
        bounds.max[1] + 1.0,
        bounds.max[2] + 1.0,
    ];
    min[axis] = coord;
    let tool = BoxShape {
        min,
        max,
        feature_id: feature_id.to_owned(),
    };
    boolean
        .apply(&tool, "split", feature_id)
        .map(Shape::BooleanBox)
}

fn split_shape_by_plane_mesh(
    shape: &Shape,
    plane: SplitPlane,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    const SPLIT_DEFLECTION: f64 = 0.02;
    const PLANE_EPS: f64 = 1.0e-7;
    let data = crate::mesh::build_mesh_data(shape, Mat3::IDENTITY, SPLIT_DEFLECTION);
    let vertices: Vec<[f64; 3]> = data
        .vertices
        .chunks_exact(3)
        .map(|c| [c[0] as f64, c[1] as f64, c[2] as f64])
        .collect();
    let signed_dist: Vec<f64> = vertices
        .iter()
        .map(|&v| {
            let s = dot(plane.normal, v) - plane.offset;
            if s.abs() <= PLANE_EPS { 0.0 } else { s }
        })
        .collect();

    let mut neg_faces: Vec<(&'static str, Vec<[[f64; 3]; 3]>)> = Vec::new();
    let mut pos_faces: Vec<(&'static str, Vec<[[f64; 3]; 3]>)> = Vec::new();
    let mut cap_segments_neg: Vec<([f64; 3], [f64; 3])> = Vec::new();

    let mut tri_cursor = 0usize;
    for &tri_count in &data.triangles_per_face {
        let count = tri_count as usize;
        let mut face_neg = Vec::new();
        let mut face_pos = Vec::new();
        for t in tri_cursor..tri_cursor + count {
            let idx = &data.triangles[t * 3..t * 3 + 3];
            let (i0, i1, i2) = (idx[0] as usize, idx[1] as usize, idx[2] as usize);
            let pts = [vertices[i0], vertices[i1], vertices[i2]];
            let s = [signed_dist[i0], signed_dist[i1], signed_dist[i2]];
            let has_pos = s.iter().any(|&v| v > 0.0);
            let has_neg = s.iter().any(|&v| v < 0.0);

            if !has_pos && !has_neg {
                // Coplanar with split plane.
                let tri_n = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]));
                if dot(tri_n, plane.normal) >= 0.0 {
                    face_neg.push(pts);
                } else {
                    face_pos.push(pts);
                }
                continue;
            }
            if !has_pos {
                face_neg.push(pts);
                // Check if an edge lies on the plane (two vertices with s == 0).
                for e in 0..3 {
                    let e_next = (e + 1) % 3;
                    if s[e] == 0.0 && s[e_next] == 0.0 {
                        // Edge lies on plane; outward normal of neg is +plane.normal,
                        // and triangle interior is on the third vertex side.
                        // Use triangle normal to orient consistently with straddling segments.
                        let tri_n = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]));
                        let desired_dir = cross(plane.normal, tri_n);
                        let seg_dir = sub(pts[e_next], pts[e]);
                        if dot(seg_dir, desired_dir) >= 0.0 {
                            cap_segments_neg.push((pts[e], pts[e_next]));
                        } else {
                            cap_segments_neg.push((pts[e_next], pts[e]));
                        }
                    }
                }
                continue;
            }
            if !has_neg {
                face_pos.push(pts);
                continue;
            }

            // Triangle straddles the plane: clip into neg (s <= 0) and pos (s >= 0).
            let neg_poly = clip_triangle_halfspace(pts, s, false);
            push_polygon_fan(&neg_poly, &mut face_neg);
            let pos_poly = clip_triangle_halfspace(pts, s, true);
            push_polygon_fan(&pos_poly, &mut face_pos);

            // Collect the cap segment on s == 0, oriented CCW around neg interior (viewed from +normal).
            let mut on_plane: Vec<[f64; 3]> = Vec::with_capacity(2);
            for e in 0..3 {
                let e_next = (e + 1) % 3;
                if s[e] == 0.0 {
                    on_plane.push(pts[e]);
                }
                if (s[e] < 0.0 && s[e_next] > 0.0) || (s[e] > 0.0 && s[e_next] < 0.0) {
                    on_plane.push(canonical_plane_edge_intersection(
                        pts[e], s[e], pts[e_next], s[e_next],
                    ));
                }
            }
            if on_plane.len() >= 2 {
                let a = on_plane[0];
                let b = on_plane[on_plane.len() - 1];
                if distance(a, b) > 1.0e-7 {
                    let tri_n = cross(sub(pts[1], pts[0]), sub(pts[2], pts[0]));
                    let desired_dir = cross(plane.normal, tri_n);
                    if dot(sub(b, a), desired_dir) >= 0.0 {
                        cap_segments_neg.push((a, b));
                    } else {
                        cap_segments_neg.push((b, a));
                    }
                }
            }
        }
        if !face_neg.is_empty() {
            neg_faces.push(("BSPLINE", face_neg));
        }
        if !face_pos.is_empty() {
            pos_faces.push(("BSPLINE", face_pos));
        }
        tri_cursor += count;
    }

    if neg_faces.is_empty() || pos_faces.is_empty() {
        return Ok(shape.clone());
    }

    let (u_axis, v_axis) = plane_basis(plane.normal);
    let cap_tris_neg = triangulate_cap_segments(&cap_segments_neg, plane.normal, u_axis, v_axis);
    if !cap_tris_neg.is_empty() {
        let cap_tris_pos: Vec<[[f64; 3]; 3]> = cap_tris_neg
            .iter()
            .map(|tri| [tri[0], tri[2], tri[1]])
            .collect();
        neg_faces.push(("PLANE", cap_tris_neg));
        pos_faces.push(("PLANE", cap_tris_pos));
    }

    let neg_shape = build_imported_half(shape, plane, "neg", neg_faces, feature_id)?;
    let pos_shape = build_imported_half(shape, plane, "pos", pos_faces, feature_id)?;
    Ok(Shape::Compound(CompoundShape::new(vec![
        Shape::Imported(neg_shape),
        Shape::Imported(pos_shape),
    ])))
}

fn canonical_plane_edge_intersection(
    a: [f64; 3],
    sa: f64,
    b: [f64; 3],
    sb: f64,
) -> [f64; 3] {
    let (p0, s0, p1, s1) = if quantize_cap_pt(a) <= quantize_cap_pt(b) {
        (a, sa, b, sb)
    } else {
        (b, sb, a, sa)
    };
    let t = s0 / (s0 - s1);
    add(p0, scale(sub(p1, p0), t))
}

fn quantize_cap_pt(p: [f64; 3]) -> [i64; 3] {
    [
        (p[0] * 1.0e5).round() as i64,
        (p[1] * 1.0e5).round() as i64,
        (p[2] * 1.0e5).round() as i64,
    ]
}

fn clip_triangle_halfspace(
    pts: [[f64; 3]; 3],
    s: [f64; 3],
    keep_positive: bool,
) -> Vec<[f64; 3]> {
    let inside = |val: f64| if keep_positive { val >= 0.0 } else { val <= 0.0 };
    let mut out = Vec::with_capacity(4);
    for i in 0..3 {
        let j = (i + 1) % 3;
        let in_i = inside(s[i]);
        let in_j = inside(s[j]);
        if in_i {
            out.push(pts[i]);
        }
        if (s[i] < 0.0 && s[j] > 0.0) || (s[i] > 0.0 && s[j] < 0.0) {
            out.push(canonical_plane_edge_intersection(
                pts[i], s[i], pts[j], s[j],
            ));
        }
        let _ = in_j;
    }
    out
}

fn push_polygon_fan(poly: &[[f64; 3]], out: &mut Vec<[[f64; 3]; 3]>) {
    if poly.len() < 3 {
        return;
    }
    for i in 1..poly.len() - 1 {
        let tri = [poly[0], poly[i], poly[i + 1]];
        let n = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]));
        if dot(n, n) > 1.0e-18 {
            out.push(tri);
        }
    }
}

fn triangulate_cap_segments(
    segments: &[([f64; 3], [f64; 3])],
    normal: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> Vec<[[f64; 3]; 3]> {
    if segments.is_empty() {
        return Vec::new();
    }
    // Build directed adjacency map from quantized start point -> (end point, index).
    let q2d = |p: [f64; 3]| -> [i64; 2] {
        [
            (dot(p, u_axis) * 1.0e5).round() as i64,
            (dot(p, v_axis) * 1.0e5).round() as i64,
        ]
    };
    let mut adj: BTreeMap<[i64; 2], Vec<usize>> = BTreeMap::new();
    for (idx, &(a, b)) in segments.iter().enumerate() {
        if q2d(a) == q2d(b) {
            continue;
        }
        adj.entry(q2d(a)).or_default().push(idx);
    }
    let mut used = vec![false; segments.len()];
    let mut loops: Vec<Vec<[f64; 3]>> = Vec::new();
    for start_idx in 0..segments.len() {
        if used[start_idx] || q2d(segments[start_idx].0) == q2d(segments[start_idx].1) {
            continue;
        }
        used[start_idx] = true;
        let start_key = q2d(segments[start_idx].0);
        let mut loop_pts = vec![segments[start_idx].0];
        let mut curr = segments[start_idx].1;
        let mut curr_key = q2d(curr);
        let mut guard = 0usize;
        while curr_key != start_key && guard <= segments.len() {
            guard += 1;
            loop_pts.push(curr);
            let Some(candidates) = adj.get(&curr_key) else {
                break;
            };
            let Some(&next_idx) = candidates.iter().find(|&&i| !used[i]) else {
                break;
            };
            used[next_idx] = true;
            curr = segments[next_idx].1;
            curr_key = q2d(curr);
        }
        if curr_key == start_key && loop_pts.len() >= 3 {
            loops.push(loop_pts);
        }
    }

    if loops.is_empty() {
        return Vec::new();
    }

    let signed_area_2d = |poly: &[[f64; 3]]| -> f64 {
        (0..poly.len())
            .map(|i| {
                let j = (i + 1) % poly.len();
                let (ui, vi) = (dot(poly[i], u_axis), dot(poly[i], v_axis));
                let (uj, vj) = (dot(poly[j], u_axis), dot(poly[j], v_axis));
                ui * vj - uj * vi
            })
            .sum::<f64>()
            * 0.5
    };

    let mut outers: Vec<Vec<[f64; 3]>> = Vec::new();
    let mut holes: Vec<Vec<[f64; 3]>> = Vec::new();
    for poly in loops {
        if signed_area_2d(&poly) >= 0.0 {
            outers.push(poly);
        } else {
            holes.push(poly);
        }
    }

    // Bridge each hole (CW) into an enclosing outer loop (CCW).
    // Sort holes by descending max-u so outer-most holes bridge first.
    holes.sort_by(|a, b| {
        let max_u = |p: &[[f64; 3]]| {
            p.iter()
                .map(|pt| dot(*pt, u_axis))
                .fold(f64::NEG_INFINITY, f64::max)
        };
        max_u(b)
            .partial_cmp(&max_u(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for hole in holes {
        if outers.is_empty() {
            outers.push(hole);
            continue;
        }
        let Some((h_idx, _)) = hole
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                dot(**a, u_axis)
                    .partial_cmp(&dot(**b, u_axis))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        else {
            continue;
        };
        let hp = [dot(hole[h_idx], u_axis), dot(hole[h_idx], v_axis)];
        let mut best_outer: Option<(usize, usize, f64)> = None;
        for (o_i, outer) in outers.iter().enumerate() {
            // Ray +u from hp against edges of outer.
            let mut min_u_hit = f64::INFINITY;
            let mut hit_edge_idx = 0usize;
            for i in 0..outer.len() {
                let j = (i + 1) % outer.len();
                let a = [dot(outer[i], u_axis), dot(outer[i], v_axis)];
                let b = [dot(outer[j], u_axis), dot(outer[j], v_axis)];
                let crosses = (a[1] <= hp[1] && b[1] > hp[1]) || (b[1] <= hp[1] && a[1] > hp[1]);
                if !crosses {
                    continue;
                }
                let t = (hp[1] - a[1]) / (b[1] - a[1]);
                let u_hit = a[0] + t * (b[0] - a[0]);
                if u_hit >= hp[0] - 1.0e-9 && u_hit < min_u_hit {
                    min_u_hit = u_hit;
                    // Pick the endpoint of (i, j) with larger u.
                    hit_edge_idx = if a[0] >= b[0] { i } else { j };
                }
            }
            if min_u_hit.is_finite()
                && best_outer.is_none_or(|(_, _, prev_u)| min_u_hit < prev_u)
            {
                best_outer = Some((o_i, hit_edge_idx, min_u_hit));
            }
        }
        if let Some((o_i, o_idx, _)) = best_outer {
            let outer = &mut outers[o_i];
            let mut spliced = Vec::with_capacity(outer.len() + hole.len() + 2);
            spliced.extend_from_slice(&outer[..=o_idx]);
            for step in 0..=hole.len() {
                spliced.push(hole[(h_idx + step) % hole.len()]);
            }
            spliced.push(outer[o_idx]);
            spliced.extend_from_slice(&outer[o_idx + 1..]);
            *outer = spliced;
        }
    }

    let mut out = Vec::new();
    for poly in outers {
        let tris = ear_clip_3d_planar(&poly, normal, u_axis, v_axis);
        out.extend(tris);
    }
    out
}

fn ear_clip_3d_planar(
    poly: &[[f64; 3]],
    normal: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
) -> Vec<[[f64; 3]; 3]> {
    let mut pts_2d: Vec<[f64; 2]> = poly
        .iter()
        .map(|&p| [dot(p, u_axis), dot(p, v_axis)])
        .collect();
    let mut pts_3d = poly.to_vec();
    // Compute signed area in (u, v); if negative, reverse so it's CCW (+normal).
    let signed_area: f64 = (0..pts_2d.len())
        .map(|i| {
            let j = (i + 1) % pts_2d.len();
            pts_2d[i][0] * pts_2d[j][1] - pts_2d[j][0] * pts_2d[i][1]
        })
        .sum::<f64>()
        * 0.5;
    if signed_area < 0.0 {
        pts_2d.reverse();
        pts_3d.reverse();
    }
    let mut indices: Vec<usize> = (0..pts_2d.len()).collect();
    let mut tris = Vec::new();
    let mut guard = indices.len() * indices.len() + 4;
    while indices.len() > 3 && guard > 0 {
        guard -= 1;
        let n = indices.len();
        let mut clipped = false;
        for i in 0..n {
            let prev = indices[(i + n - 1) % n];
            let curr = indices[i];
            let next = indices[(i + 1) % n];
            let (a, b, c) = (pts_2d[prev], pts_2d[curr], pts_2d[next]);
            let cross2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if cross2 <= 1.0e-12 {
                continue;
            }
            let same_pt = |p: [f64; 2], q: [f64; 2]| {
                (p[0] - q[0]).abs() <= 1.0e-9 && (p[1] - q[1]).abs() <= 1.0e-9
            };
            let any_inside = indices.iter().any(|&k| {
                k != prev
                    && k != curr
                    && k != next
                    && !same_pt(pts_2d[k], a)
                    && !same_pt(pts_2d[k], b)
                    && !same_pt(pts_2d[k], c)
                    && point_in_triangle_2d(pts_2d[k], a, b, c)
            });
            if any_inside {
                continue;
            }
            let mut tri = [pts_3d[prev], pts_3d[curr], pts_3d[next]];
            let tri_n = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]));
            if dot(tri_n, normal) < 0.0 {
                tri.swap(1, 2);
            }
            tris.push(tri);
            indices.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if indices.len() == 3 {
        let mut tri = [pts_3d[indices[0]], pts_3d[indices[1]], pts_3d[indices[2]]];
        let tri_n = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]));
        if dot(tri_n, normal) < 0.0 {
            tri.swap(1, 2);
        }
        if dot(tri_n, tri_n) > 1.0e-18 {
            tris.push(tri);
        }
    }
    tris
}

fn point_in_triangle_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let c1 = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let c2 = (c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0]);
    let c3 = (a[0] - c[0]) * (p[1] - c[1]) - (a[1] - c[1]) * (p[0] - c[0]);
    c1 >= -1.0e-12 && c2 >= -1.0e-12 && c3 >= -1.0e-12
}

fn build_imported_half(
    shape: &Shape,
    plane: SplitPlane,
    side: &str,
    face_tris: Vec<(&'static str, Vec<[[f64; 3]; 3]>)>,
    feature_id: &str,
) -> Result<ImportedShape, WorkerError> {
    let raw_faces: Vec<ImportedFaceSpec> = face_tris
        .into_iter()
        .map(|(surface_type, triangles)| ImportedFaceSpec {
            surface_type,
            triangles,
            perimeter: 0.0,
            curved_perimeter: 0.0,
            radius: None,
            bottom_radius: None,
            top_radius: None,
        })
        .collect();
    let digest_input = json!({
        "base": shape.fingerprint(),
        "normal": plane.normal,
        "offset": plane.offset,
        "side": side,
    })
    .to_string();
    let asset_sha = sha256_hex_str(&digest_input);
    ImportedShape::from_spec(feature_id, &asset_sha, raw_faces, Vec::new()).map_err(|msg| {
        WorkerError::new(
            "BUILD_FAILED",
            format!("Feature `{feature_id}` split failed: {msg}"),
        )
        .feature(feature_id)
    })
}
