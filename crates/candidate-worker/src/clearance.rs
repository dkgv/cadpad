//! Distance and overlap of two placed parts, measured on their real geometry.
//!
//! Distances come from closely fitted surface meshes (closed forms for convex
//! primitives); overlap volumes come from the kernel's solid intersection. A
//! part sitting in a pocket or hole of another part is therefore clear of it,
//! which neither convex hulls nor bounding boxes can tell.
use crate::WorkerError;
use crate::geometry::{Mat3, Pose, sub};
use crate::mesh::build_local_mesh;
use crate::model::BuiltOccurrence;
use crate::primitives::Shape;
use cadpad_core::mates::measure::{PreparedMesh, min_clearance, overlap_depth};
use cadpad_core::mates::types::Pose as MeshPose;
use serde_json::Value;

/// Chord deviation of the meshes distances are measured on.
const DEFLECTION_MM: f64 = 0.02;
/// How far a measured distance can be off: both surfaces may deviate.
pub(crate) const DISTANCE_TOLERANCE_MM: f64 = 2.0 * DEFLECTION_MM;
/// Shared volume below this is rounding on touching faces.
const VOLUME_TOLERANCE_MM3: f64 = 1.0e-4;

pub(crate) struct PairMeasure {
    pub distance: f64,
    pub points: Option<([f64; 3], [f64; 3])>,
    /// `None` when the solids overlap but the kernel could not intersect them.
    pub volume: Option<f64>,
    pub interfering: bool,
}

/// One occurrence at its measured pose, with its mesh in world coordinates.
pub(crate) struct Placed<'a> {
    occurrence: &'a BuiltOccurrence,
    pose: Pose,
    mesh: PreparedMesh,
    min: [f64; 3],
    max: [f64; 3],
}

impl<'a> Placed<'a> {
    pub fn new(occurrence: &'a BuiltOccurrence, pose: Pose) -> Result<Self, WorkerError> {
        let failed = |reason: String| {
            WorkerError::simple(format!(
                "Could not measure instance `{}`: {reason}",
                occurrence.name
            ))
        };
        // Weld in the part's own frame, where shared corners are identical.
        let mut mesh = build_local_mesh(&occurrence.shape, DEFLECTION_MM).welded();
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for vertex in &mut mesh.vertices {
            let point = pose.point([vertex.x, vertex.y, vertex.z]);
            [vertex.x, vertex.y, vertex.z] = point;
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
        let mesh = PreparedMesh::new(&mesh).map_err(|error| failed(error.to_string()))?;
        Ok(Self {
            occurrence,
            pose,
            mesh,
            min,
            max,
        })
    }

    fn could_contain(&self, other: &Self) -> bool {
        (0..3).all(|axis| {
            self.min[axis] <= other.min[axis] + DISTANCE_TOLERANCE_MM
                && self.max[axis] >= other.max[axis] - DISTANCE_TOLERANCE_MM
        })
    }
}

/// The pose the motion module froze for `occurrence`, or its built pose when
/// the request carries none. Motion poses act on the already rotated part.
pub(crate) fn requested_pose(
    occurrence: &BuiltOccurrence,
    poses: Option<&Value>,
) -> Result<Pose, WorkerError> {
    let Some(value) = poses.and_then(|poses| poses.get(&occurrence.name)) else {
        return Ok(occurrence.pose);
    };
    let invalid = || WorkerError::simple(format!("Invalid pose for `{}`", occurrence.name));
    let position: [f64; 3] =
        serde_json::from_value(value["position"].clone()).map_err(|_| invalid())?;
    let [x, y, z, w]: [f64; 4] =
        serde_json::from_value(value["quaternion"].clone()).map_err(|_| invalid())?;
    let rotation = Mat3([
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]);
    Ok(Pose {
        rotation: rotation.mul(occurrence.rotation),
        translation: position,
    })
}

pub(crate) fn measure_pair(a: &Placed<'_>, b: &Placed<'_>) -> Result<PairMeasure, WorkerError> {
    let failed = |reason: String| {
        WorkerError::simple(format!(
            "Could not measure `{}` against `{}`: {reason}",
            a.occurrence.name, b.occurrence.name
        ))
    };
    let (distance, points) = distance(a, b).map_err(failed)?;
    // An open mesh cannot tell nesting, so a gap then only counts as clear
    // when neither part could enclose the other.
    let closed = a.mesh.is_closed() && b.mesh.is_closed();
    if distance > DISTANCE_TOLERANCE_MM
        && (closed || !(a.could_contain(b) || b.could_contain(a)))
    {
        return Ok(PairMeasure {
            distance,
            points,
            volume: Some(0.0),
            interfering: false,
        });
    }
    let solid = solid_volume(a, b);
    let depth = overlap_depth(&a.mesh, &MeshPose::IDENTITY, &b.mesh, &MeshPose::IDENTITY);
    let (volume, interfering) = match (solid, depth) {
        // A solid intersection that found nothing where the surfaces clearly
        // run into each other is a kernel miss, not a clearance.
        (Ok(volume), Ok(depth))
            if volume <= VOLUME_TOLERANCE_MM3 && depth > DISTANCE_TOLERANCE_MM =>
        {
            (None, true)
        }
        (Ok(volume), _) if volume > VOLUME_TOLERANCE_MM3 => (Some(volume), true),
        (Ok(_), _) => (Some(0.0), false),
        (Err(_), Ok(depth)) if depth > DISTANCE_TOLERANCE_MM => (None, true),
        (Err(_), Ok(_)) => (Some(0.0), false),
        (Err(solid), Err(mesh)) => return Err(failed(format!("{solid}; {mesh}"))),
    };
    Ok(PairMeasure {
        distance: if interfering { 0.0 } else { distance },
        points,
        volume,
        interfering,
    })
}

type Witness = Option<([f64; 3], [f64; 3])>;

fn distance(a: &Placed<'_>, b: &Placed<'_>) -> Result<(f64, Witness), String> {
    let convex = |shape: &Shape| {
        matches!(
            shape,
            Shape::Box(_) | Shape::Sphere(_) | Shape::Cylinder(_) | Shape::Cone(_)
        )
    };
    if convex(&a.occurrence.shape) && convex(&b.occurrence.shape) {
        let at = |placed: &Placed<'_>| {
            let mut occurrence = placed.occurrence.clone();
            occurrence.pose = placed.pose;
            occurrence
        };
        return Ok(crate::plan::occurrence_distance_points(&at(a), &at(b)));
    }
    let clearance = min_clearance(&a.mesh, &MeshPose::IDENTITY, &b.mesh, &MeshPose::IDENTITY)
        .map_err(|error| error.to_string())?;
    Ok((
        clearance.distance,
        Some((clearance.point_a, clearance.point_b)),
    ))
}

/// Volume shared by the two solids, measured in the frame of `a`.
fn solid_volume(a: &Placed<'_>, b: &Placed<'_>) -> Result<f64, String> {
    let to_a = a.pose.rotation.transpose();
    let rotation = to_a.mul(b.pose.rotation);
    let translation = to_a.mul_vec(sub(b.pose.translation, a.pose.translation));
    let volume = crate::brep::common_volume(
        &a.occurrence.shape,
        &b.occurrence.shape,
        rotation,
        translation,
    )
    .map_err(|error| error.message)?;
    let limit = a
        .occurrence
        .shape
        .volume()
        .min(b.occurrence.shape.volume());
    if !volume.is_finite() || volume < -VOLUME_TOLERANCE_MM3 || volume > limit * 1.001 + 1.0e-3 {
        return Err("the solid intersection is not plausible".into());
    }
    Ok(volume)
}
