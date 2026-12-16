//! Compound wrapper for accumulated additive solids that stay separate
//! (disjoint or touching) rather than fusing into one analytic profile.
use crate::geometry::{Bounds, MassProperties, Mat3, dot, sha256_hex_str, sub};
use crate::primitives::{Axis, EdgeInfo, FaceInfo, Shape, parallel_axis_shift};
use crate::profile::EdgeGeometry3D;
use serde_json::json;

#[derive(Clone, Debug)]
pub struct CompoundShape {
    pub shapes: Vec<Shape>,
    /// Subtractive tools accumulated on the compound. Their volumes reduce the
    /// additive sum and their faces/roles extend the published feature map.
    pub cuts: Vec<Shape>,
}

impl CompoundShape {
    pub fn new(shapes: Vec<Shape>) -> Self {
        Self {
            shapes,
            cuts: Vec::new(),
        }
    }

    pub fn with_cuts(shapes: Vec<Shape>, cuts: Vec<Shape>) -> Self {
        Self { shapes, cuts }
    }

    /// Accumulate an additive shape onto any existing shape, flattening a
    /// compound operand so cuts stay attached to one compound.
    pub fn accumulate_add(existing: Shape, added: Shape) -> Shape {
        match existing {
            Shape::Compound(mut compound) => {
                match added {
                    Shape::Compound(other) => {
                        compound.shapes.extend(other.shapes);
                        compound.cuts.extend(other.cuts);
                    }
                    other => compound.shapes.push(other),
                }
                Shape::Compound(compound)
            }
            other => Shape::Compound(CompoundShape::new(vec![other, added])),
        }
    }

    /// Accumulate a cut tool onto any existing shape.
    pub fn add_cut(existing: &Shape, cut: Shape) -> Shape {
        match existing {
            Shape::Compound(compound) => {
                let mut updated = compound.clone();
                updated.cuts.push(cut);
                Shape::Compound(updated)
            }
            other => Shape::Compound(CompoundShape::with_cuts(vec![other.clone()], vec![cut])),
        }
    }

    pub fn feature_id(&self) -> &str {
        self.shapes
            .first()
            .map(Shape::feature_id)
            .unwrap_or("?")
    }

    pub fn solid_count(&self) -> usize {
        self.shapes.iter().map(Shape::solid_count).sum()
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "compound",
            "shapes": self.shapes.iter().map(Shape::fingerprint).collect::<Vec<_>>(),
            "cuts": self.cuts.iter().map(Shape::fingerprint).collect::<Vec<_>>(),
        });
        sha256_hex_str(&canonical.to_string())
    }

    fn shapes_volume(&self) -> f64 {
        self.shapes.iter().map(Shape::volume).sum()
    }

    fn cuts_volume(&self) -> f64 {
        self.cuts.iter().map(Shape::volume).sum()
    }

    fn shapes_area(&self) -> f64 {
        self.shapes.iter().map(Shape::area).sum()
    }

    pub fn volume(&self) -> f64 {
        let shapes = self.shapes_volume();
        if self.cuts.is_empty() {
            return shapes;
        }
        let cuts = self.cuts_volume();
        if shapes > cuts + 1.0e-9 {
            shapes - cuts
        } else {
            shapes
        }
    }

    pub fn area(&self) -> f64 {
        let shapes = self.shapes_area();
        if self.cuts.is_empty() {
            shapes
        } else {
            shapes + self.cuts.iter().map(Shape::area).sum::<f64>()
        }
    }

    pub fn mass_properties(&self) -> MassProperties {
        if self.cuts.is_empty() {
            return self.additive_mass_properties(true);
        }
        let shapes = self.shapes_volume();
        let cuts = self.cuts_volume();
        if shapes <= cuts + 1.0e-9 {
            return self.additive_mass_properties(false);
        }
        let mut volume = 0.0;
        let mut moment = [0.0; 3];
        let mut signed = Vec::with_capacity(self.shapes.len() + self.cuts.len());
        for shape in &self.shapes {
            let mass = shape.local_mass_properties();
            volume += mass.volume;
            for axis in 0..3 {
                moment[axis] += mass.volume * mass.centroid[axis];
            }
            signed.push((1.0, mass));
        }
        for shape in &self.cuts {
            let mass = shape.local_mass_properties();
            volume -= mass.volume;
            for axis in 0..3 {
                moment[axis] -= mass.volume * mass.centroid[axis];
            }
            signed.push((-1.0, mass));
        }
        let centroid = if volume.abs() > 1.0e-15 {
            [moment[0] / volume, moment[1] / volume, moment[2] / volume]
        } else {
            [0.0; 3]
        };
        let mut inertia = [[0.0; 3]; 3];
        for (coefficient, mass) in signed {
            let shifted = parallel_axis_shift(
                mass.inertia,
                mass.volume,
                sub(mass.centroid, centroid),
            );
            for row in 0..3 {
                for col in 0..3 {
                    inertia[row][col] += coefficient * shifted[row][col];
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

    fn additive_mass_properties(&self, subtract_cuts: bool) -> MassProperties {
        let mut volume = 0.0;
        let mut moment = [0.0; 3];
        for shape in &self.shapes {
            let mass = shape.local_mass_properties();
            volume += mass.volume;
            for axis in 0..3 {
                moment[axis] += mass.volume * mass.centroid[axis];
            }
        }
        let centroid = if volume.abs() > 1.0e-15 {
            [moment[0] / volume, moment[1] / volume, moment[2] / volume]
        } else {
            [0.0; 3]
        };
        let mut inertia = [[0.0; 3]; 3];
        for shape in &self.shapes {
            let mass = shape.local_mass_properties();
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
        if subtract_cuts {
            volume -= self.cuts_volume();
        }
        MassProperties {
            volume,
            area: self.area(),
            centroid,
            inertia,
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        let mut any = false;
        let shapes = if self.shapes.is_empty() {
            self.cuts.as_slice()
        } else {
            self.shapes.as_slice()
        };
        for shape in shapes {
            let bounds = shape.rotated_bounds(rotation);
            any = true;
            for axis in 0..3 {
                min[axis] = min[axis].min(bounds.min[axis]);
                max[axis] = max[axis].max(bounds.max[axis]);
            }
        }
        if !any {
            return Bounds::from_min_max([0.0; 3], [0.0; 3]);
        }
        Bounds::from_min_max(min, max)
    }

    pub fn face_count(&self) -> usize {
        self.shapes.iter().chain(self.cuts.iter()).map(Shape::face_count).sum()
    }

    pub fn edge_count(&self) -> usize {
        self.shapes.iter().chain(self.cuts.iter()).map(Shape::edge_count).sum()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.face_count();
            if index < offset + count {
                return shape.face_info(index - offset);
            }
            offset += count;
        }
        panic!("compound face index {index} out of range");
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.edge_count();
            if index < offset + count {
                return shape.edge_info(index - offset);
            }
            offset += count;
        }
        panic!("compound edge index {index} out of range");
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.face_count();
            if index < offset + count {
                return shape.face_rotated_bounds(index - offset, rotation);
            }
            offset += count;
        }
        panic!("compound face index {index} out of range");
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.edge_count();
            if index < offset + count {
                return shape.edge_rotated_bounds(index - offset, rotation);
            }
            offset += count;
        }
        panic!("compound edge index {index} out of range");
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.edge_count();
            if index < offset + count {
                return shape.edge_circle(index - offset);
            }
            offset += count;
        }
        None
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.edge_count();
            if index < offset + count {
                return shape.edge_line(index - offset);
            }
            offset += count;
        }
        None
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            let count = shape.edge_count();
            if index < offset + count {
                return shape.edge_geometry(index - offset);
            }
            offset += count;
        }
        None
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let mut best = [0.0; 3];
        let mut best_value = f64::NEG_INFINITY;
        for shape in &self.shapes {
            let point = shape.support_local(direction);
            let value = dot(direction, point);
            if value > best_value {
                best_value = value;
                best = point;
            }
        }
        best
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let mut roles = Vec::new();
        let mut offset = 0usize;
        for shape in self.shapes.iter().chain(self.cuts.iter()) {
            for (key, face) in shape.feature_roles() {
                roles.push((key, face + offset));
            }
            offset += shape.face_count();
        }
        roles
    }
}
