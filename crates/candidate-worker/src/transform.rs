//! Rigid-transform wrapper for accumulated part geometry.
use crate::geometry::{Bounds, MassProperties, Mat3, add, normalize, sha256_hex};
use crate::primitives::{Axis, EdgeInfo, FaceInfo, Shape};
use crate::profile::EdgeGeometry3D;
use serde_json::json;
use std::f64::consts::TAU;

/// A shape `inner` transformed as `p' = rotation * p + translation`.
/// `rotation` is an orthogonal matrix (determinant ±1), so reflection is
/// represented exactly without changing topology.
#[derive(Clone, Debug)]
pub struct TransformedShape {
    pub inner: Box<Shape>,
    pub rotation: Mat3,
    pub translation: [f64; 3],
}

impl TransformedShape {
    pub fn wrap(inner: Shape, rotation: Mat3, translation: [f64; 3]) -> Self {
        match inner {
            Shape::Transformed(existing) => Self::wrap(
                *existing.inner,
                rotation.mul(existing.rotation),
                add(rotation.mul_vec(existing.translation), translation),
            ),
            other => Self {
                inner: Box::new(other),
                rotation,
                translation,
            },
        }
    }

    pub fn point(&self, point: [f64; 3]) -> [f64; 3] {
        add(self.rotation.mul_vec(point), self.translation)
    }

    fn vector(&self, vector: [f64; 3]) -> [f64; 3] {
        self.rotation.mul_vec(vector)
    }

    pub fn feature_id(&self) -> &str {
        self.inner.feature_id()
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "transformed",
            "inner": self.inner.fingerprint(),
            "rotation": self.rotation.0,
            "translation": self.translation,
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    pub fn volume(&self) -> f64 {
        self.inner.volume()
    }

    pub fn area(&self) -> f64 {
        self.inner.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        let rotated = self.inner.local_mass_properties().rotated(self.rotation);
        MassProperties {
            volume: rotated.volume,
            area: rotated.area,
            centroid: add(rotated.centroid, self.translation),
            inertia: rotated.inertia,
        }
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        let combined = rotation.mul(self.rotation);
        let offset = rotation.mul_vec(self.translation);
        self.inner.rotated_bounds(combined).translated(offset)
    }

    pub fn face_count(&self) -> usize {
        self.inner.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.inner.edge_count()
    }

    pub fn solid_count(&self) -> usize {
        self.inner.solid_count()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        let mut info = self.inner.face_info(index);
        info.center = self.point(info.center);
        if let Some(normal) = info.normal {
            info.normal = Some(normalize(self.vector(normal)));
        }
        info
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        let mut info = self.inner.edge_info(index);
        info.center = self.point(info.center);
        info
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let combined = rotation.mul(self.rotation);
        let offset = rotation.mul_vec(self.translation);
        self.inner.face_rotated_bounds(index, combined).translated(offset)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        let combined = rotation.mul(self.rotation);
        let offset = rotation.mul_vec(self.translation);
        self.inner.edge_rotated_bounds(index, combined).translated(offset)
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        self.inner.edge_circle(index).map(|(center, radius, axis)| {
            (
                self.point(center),
                radius,
                axis_from_direction(self.vector(axis.direction())),
            )
        })
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        self.inner
            .edge_line(index)
            .map(|(start, end)| (self.point(start), self.point(end)))
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        if let Some(geometry) = self.inner.edge_geometry(index) {
            return Some(transform_edge_geometry(&geometry, self.rotation, self.translation));
        }
        self.inner.edge_circle(index).map(|(center, radius, axis)| {
            let (u, v, _) = axis.basis();
            let geometry = EdgeGeometry3D::Arc {
                center,
                e1: u,
                e2: v,
                radius,
                start_angle: 0.0,
                sweep: TAU,
            };
            transform_edge_geometry(&geometry, self.rotation, self.translation)
        })
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        let local_direction = self.rotation.transpose().mul_vec(direction);
        self.point(self.inner.support_local(local_direction))
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        self.inner.feature_roles()
    }
}

fn axis_from_direction(direction: [f64; 3]) -> Axis {
    let mut best = 0usize;
    for index in 1..3 {
        if direction[index].abs() > direction[best].abs() {
            best = index;
        }
    }
    match (best, direction[best] >= 0.0) {
        (0, true) => Axis::X,
        (0, false) => Axis::NegX,
        (1, true) => Axis::Y,
        (1, false) => Axis::NegY,
        (2, true) => Axis::Z,
        _ => Axis::NegZ,
    }
}

fn transform_edge_geometry(
    edge: &EdgeGeometry3D,
    rotation: Mat3,
    translation: [f64; 3],
) -> EdgeGeometry3D {
    let point = |p: [f64; 3]| add(rotation.mul_vec(p), translation);
    match edge {
        EdgeGeometry3D::Line { start, end } => EdgeGeometry3D::Line {
            start: point(*start),
            end: point(*end),
        },
        EdgeGeometry3D::Arc {
            center,
            e1,
            e2,
            radius,
            start_angle,
            sweep,
        } => EdgeGeometry3D::Arc {
            center: point(*center),
            e1: rotation.mul_vec(*e1),
            e2: rotation.mul_vec(*e2),
            radius: *radius,
            start_angle: *start_angle,
            sweep: *sweep,
        },
    }
}
