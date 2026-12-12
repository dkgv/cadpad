//! Shared types for automatic assembly: shape fitting on meshes (`fit`), mate
//! inference (`solve`) and mesh measurement (`measure`).
//!
//! Everything is in millimetres and in the mesh's own file coordinates. A
//! [`Pose`] moves a mesh from its own coordinates into the frame of the model
//! it is placed on. Every computation is deterministic: same input, same
//! output, including feature ids and candidate order.
use glam::{DQuat, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// An indexed triangle mesh with welded vertices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<DVec3>,
    pub triangles: Vec<[u32; 3]>,
}

impl Mesh {
    /// Weld a triangle soup (as read from an STL) by exact `f32` coordinates.
    /// `-0.0` and `0.0` weld together. Degenerate triangles (two equal
    /// welded corners) are dropped. Vertex order is first-seen order.
    pub fn from_soup(soup: &[[[f32; 3]; 3]]) -> Self {
        let mut index: HashMap<[u32; 3], u32> = HashMap::new();
        let mut mesh = Mesh::default();
        for triangle in soup {
            let ids = triangle.map(|p| {
                let key = p.map(|c| if c == 0.0 { 0 } else { c.to_bits() });
                *index.entry(key).or_insert_with(|| {
                    mesh.vertices.push(DVec3::new(
                        f64::from(p[0]),
                        f64::from(p[1]),
                        f64::from(p[2]),
                    ));
                    (mesh.vertices.len() - 1) as u32
                })
            });
            if ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2] {
                mesh.triangles.push(ids);
            }
        }
        mesh
    }

    /// Parse a binary STL (80-byte header, u32 count, 50 bytes per facet).
    pub fn from_binary_stl(bytes: &[u8]) -> Option<Self> {
        let count = u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?) as usize;
        if bytes.len() < 84 + count.checked_mul(50)? {
            return None;
        }
        let mut soup = Vec::with_capacity(count);
        for i in 0..count {
            let at = 84 + i * 50 + 12; // skip the stored normal
            let f = |k: usize| {
                let o = at + k * 4;
                f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap())
            };
            soup.push([[f(0), f(1), f(2)], [f(3), f(4), f(5)], [f(6), f(7), f(8)]]);
        }
        Some(Self::from_soup(&soup))
    }

    pub fn corners(&self, triangle: usize) -> [DVec3; 3] {
        self.triangles[triangle].map(|i| self.vertices[i as usize])
    }

    /// Unnormalized normal (length = twice the area), by winding.
    pub fn cross(&self, triangle: usize) -> DVec3 {
        let [a, b, c] = self.corners(triangle);
        (b - a).cross(c - a)
    }

    pub fn area(&self, triangle: usize) -> f64 {
        self.cross(triangle).length() / 2.0
    }

    pub fn transformed(&self, pose: &Pose) -> Mesh {
        Mesh {
            vertices: self.vertices.iter().map(|v| pose.apply(*v)).collect(),
            triangles: self.triangles.clone(),
        }
    }
}

/// A rigid motion: rotate, then translate.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Pose {
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: [f64; 4],
    /// Millimetres.
    pub translation: [f64; 3],
}

impl Pose {
    pub const IDENTITY: Pose = Pose {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation: [0.0, 0.0, 0.0],
    };

    pub fn new(rotation: DQuat, translation: DVec3) -> Self {
        Self {
            rotation: rotation.normalize().to_array(),
            translation: translation.to_array(),
        }
    }

    pub fn quat(&self) -> DQuat {
        DQuat::from_array(self.rotation).normalize()
    }

    pub fn offset(&self) -> DVec3 {
        DVec3::from_array(self.translation)
    }

    pub fn apply(&self, point: DVec3) -> DVec3 {
        self.quat() * point + self.offset()
    }

    pub fn apply_vector(&self, vector: DVec3) -> DVec3 {
        self.quat() * vector
    }

    /// `self` after `first`: `self.then_after(first).apply(p) == self.apply(first.apply(p))`.
    pub fn then_after(&self, first: &Pose) -> Pose {
        Pose::new(
            self.quat() * first.quat(),
            self.quat() * first.offset() + self.offset(),
        )
    }

    pub fn inverse(&self) -> Pose {
        let q = self.quat().inverse();
        Pose::new(q, -(q * self.offset()))
    }
}

/// Which side of a curved surface the material is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// Normals point away from the axis or centre: a shaft, boss or ball.
    Outward,
    /// Normals point towards the axis or centre: a bore, hole or socket.
    Inward,
}

/// A fitted analytic surface. Directions are unit vectors; `axis_point` is
/// the point on the axis closest to the origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Surface {
    Plane {
        point: [f64; 3],
        /// Outward normal (away from material).
        normal: [f64; 3],
    },
    Cylinder {
        axis_point: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        side: Side,
        /// Set when the region is a thread (helical flanks around one axis):
        /// `radius` is then the radius that matters for fit, the major
        /// radius of an outward (external) thread or the minor radius of an
        /// inward (internal) one.
        thread: Option<Thread>,
    },
    Cone {
        apex: [f64; 3],
        /// Points from the apex into the cone.
        axis: [f64; 3],
        /// Radians, in (0, pi/2).
        half_angle: f64,
        side: Side,
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
        side: Side,
    },
    Torus {
        center: [f64; 3],
        axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        side: Side,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Thread {
    pub major_radius: f64,
    pub minor_radius: f64,
    /// Axial distance per turn (the lead, for multi-start threads), when it
    /// could be measured.
    pub pitch: Option<f64>,
    /// Handedness, when it could be measured (needs `pitch`).
    pub hand: Option<Hand>,
    /// Where the helix is, so two threads can be meshed in phase. Set only
    /// together with `pitch` and `hand`.
    pub phase: Option<ThreadPhase>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Hand {
    /// Advances along `axis` when turned anticlockwise seen from the tip of
    /// `axis` (right-hand rule about `axis`): an ordinary thread.
    Right,
    Left,
}

/// The helix at the major radius (the crest of an external thread, the
/// root of an internal one: the two coincide when meshed), given as where
/// it crosses one reference half-plane.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadPhase {
    /// Unit vector perpendicular to the cylinder's `axis`; it moves with the
    /// mesh like any direction.
    pub reference: [f64; 3],
    /// Signed distance along `axis` from `axis_point` at which the helix
    /// crosses the half-plane spanned by `axis` and `reference`, reduced to
    /// `[0, pitch)`. Along a right-hand helix the height rises by
    /// `φ/2π · pitch` as the angle φ about `axis` (right-hand rule) grows, so
    /// turning the part by θ about `axis` moves the crossing by
    /// `−θ/2π · pitch` for `Hand::Right` and `+θ/2π · pitch` for
    /// `Hand::Left`, modulo `pitch`.
    pub offset: f64,
}

/// One fitted feature of a mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Feature {
    /// `<kind>_<n>`, e.g. `cylinder_2`. Numbered per kind in descending area
    /// order (ties by smallest triangle index), so ids are stable for the
    /// same mesh.
    pub id: String,
    pub surface: Surface,
    /// Total area of the triangles assigned to it (mm²).
    pub area: f64,
    /// Indices into `Mesh::triangles`, ascending.
    pub triangles: Vec<u32>,
    /// For axial surfaces (cylinder, cone, torus): the span covered along
    /// the axis, as signed distances from the axis reference point
    /// (`axis_point`, `apex` or `center`). For a plane: none.
    pub axial_span: Option<[f64; 2]>,
    /// Root-mean-square distance of the region's vertices from the surface (mm).
    pub rms_error: f64,
}

/// A mate between a feature of the moving model and one of the fixed model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mate {
    /// Planes flat against each other, normals opposed.
    Coincident { moving: String, fixed: String },
    /// Axes made identical (cylinders, cones, tori, in any combination).
    Concentric { moving: String, fixed: String },
    /// A sphere or cylinder resting on a plane.
    Tangent { moving: String, fixed: String },
    /// Sphere centres made identical.
    Centered { moving: String, fixed: String },
    /// Planes made one plane, normals the same way: side faces flush with
    /// each other, as on two beams joined end to end. Never proposed by
    /// the open search (`suggest`); asked for by an intent (`end_to_end`).
    Flush { moving: String, fixed: String },
}

/// A motion of the moving model that no mate removes, in the fixed model's frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Freedom {
    /// Translation along `direction`; `range` (mm, relative to the
    /// candidate's pose) when contact or feature extents bound it.
    Slide {
        direction: [f64; 3],
        range: Option<[f64; 2]>,
    },
    /// Rotation about an axis; `range` in radians when bounded.
    Spin {
        axis_point: [f64; 3],
        axis: [f64; 3],
        range: Option<[f64; 2]>,
    },
    /// Screw motion of meshed threads: turning by θ (right-hand rule about
    /// `axis`) advances by `θ/2π · lead` along `axis`. `lead` is signed:
    /// positive for a right-hand thread. `range` bounds the axial advance
    /// (mm, relative to the candidate's pose) when known.
    Helix {
        axis_point: [f64; 3],
        axis: [f64; 3],
        lead: f64,
        range: Option<[f64; 2]>,
    },
}

/// One way to place the moving model on the fixed one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// Moves the moving mesh from its own coordinates into the fixed mesh's.
    pub pose: Pose,
    pub mates: Vec<Mate>,
    pub free: Vec<Freedom>,
    /// Higher is better; only comparable within one `suggest` call.
    pub score: f64,
    /// Plain sentences for the user and the agent, e.g. "nut.stl cylinder_1
    /// (bore, Ø8.40) shares an axis with screw.stl cylinder_0 (shaft, Ø7.94)".
    pub evidence: Vec<String>,
    /// Penetration depth at `pose` (mm, 0 when none).
    pub penetration: f64,
    /// Approximate area of surfaces within contact tolerance at `pose` (mm²).
    pub contact_area: f64,
}

/// Result of a minimum-distance query between two posed meshes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Clearance {
    /// Smallest distance (mm); 0 when the meshes touch or overlap.
    pub distance: f64,
    /// Closest points, in the common frame.
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
}

/// Result of an overlap query between two posed closed meshes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Overlap {
    /// Some surface triangles cross.
    pub surfaces_cross: bool,
    /// One mesh lies entirely inside the other (no crossing triangles).
    pub contained: bool,
    /// Penetration depth estimate (mm): the largest distance a vertex of
    /// either mesh lies inside the other. 0 when there is no overlap.
    pub depth: f64,
    /// Overlap volume (mm³) when computed, else `None`.
    pub volume: Option<f64>,
}

impl Overlap {
    pub fn overlaps(&self) -> bool {
        self.surfaces_cross || self.contained
    }
}

/// Scores a pose of the moving mesh against the fixed mesh. The solver
/// depends on this trait so it can be tested without `measure`.
pub trait PoseScorer: Sync {
    fn cancelled(&self) -> bool {
        false
    }

    fn penetration(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> f64 {
        self.score(moving, pose, fixed).0
    }

    /// Exact at or below `limit`. Any witness above it is sufficient.
    fn penetration_up_to(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh, _limit: f64) -> f64 {
        self.penetration(moving, pose, fixed)
    }

    fn contact(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> f64 {
        self.score(moving, pose, fixed).1
    }

    /// `(penetration depth mm, contact area mm²)` with `moving` at `pose`.
    fn score(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> (f64, f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weld_drops_degenerates_and_merges_signed_zero() {
        let soup = [
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[-0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
            [[1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        ];
        let mesh = Mesh::from_soup(&soup);
        assert_eq!(mesh.vertices.len(), 3);
        assert_eq!(mesh.triangles.len(), 2);
    }

    #[test]
    fn pose_composition_and_inverse() {
        let a = Pose::new(DQuat::from_rotation_z(0.7), DVec3::new(1.0, 2.0, 3.0));
        let b = Pose::new(DQuat::from_rotation_x(-0.3), DVec3::new(-4.0, 0.5, 2.0));
        let p = DVec3::new(0.3, -1.1, 5.0);
        assert!((a.then_after(&b).apply(p) - a.apply(b.apply(p))).length() < 1e-12);
        assert!((a.inverse().apply(a.apply(p)) - p).length() < 1e-12);
    }
}
