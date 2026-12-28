//! Showing how parts move, without changing the model or its pose.
//!
//! The agent names parts, geometry to move about and amounts. The engine finds
//! the exact axis in the displayed geometry, or drives a joint of the model's
//! mechanism, and samples the poses. The viewer only plays pose tracks, so it
//! needs no knowledge of joints and shows any rigid movement.
//!
//! When the request says how parts are connected, moving one part works out
//! the others; `find_connections` suggests connections from touching faces.
use crate::{
    Core, Error, Result,
    kinematics::{Evaluation, JointState, Mechanism, Pose},
    linkage::{self, Body, Drive, Link, Linkage, Shape, Suggestion, Surface},
    motion,
    native::joints::{FREE_SLIDE_M, FREE_TURN_RAD},
};
use glam::{DAffine3, DMat3, DQuat, DVec3};
use nalgebra::{DMatrix, DVector, Matrix3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Poses are blended between samples; this keeps the blend within 0.1% of the arc.
const TURN_STEP_DEG: f64 = 5.;
const MAX_TURN_DEG: f64 = 7200.;
const MAX_SLIDE_MM: f64 = 1e5;
const JOINT_SAMPLES: usize = 32;
const MAX_POSES: usize = 40_000;
const DEFAULT_SECONDS: f64 = 1.6;
const MAX_CONNECTIONS: usize = 64;
const MAX_SEARCHED_PARTS: usize = 80;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_PARAMETER", message)
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct ShowMotion {
    pub workspace_id: String,
    pub revision: String,
    /// What the motion shows, such as `Lid opening`. At most 60 characters.
    #[schemars(length(min = 1, max = 60))]
    pub title: String,
    /// Played one after another; each starts where the one before ended.
    #[schemars(length(min = 1, max = 12))]
    pub steps: Vec<Step>,
    /// How parts are joined, from find_connections. With these, an axis move
    /// of one part also moves everything connected to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub connections: Vec<Connection>,
    /// Parts that stay in place while the others move, such as a frame. Needed
    /// with connections.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 256))]
    pub still: Vec<String>,
}
/// How two parts are joined. The built pose is the starting point, so small
/// clearances and drawn overlaps are kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Connection {
    /// One turns in the other, such as a pin in a hole or a hinge.
    Turns {
        #[schemars(length(min = 2, max = 2))]
        parts: Vec<String>,
        /// The round face or edge they turn about.
        axis: AxisFrom,
    },
    /// One slides along the other without turning, such as a drawer or a jaw.
    Slides {
        #[schemars(length(min = 2, max = 2))]
        parts: Vec<String>,
        /// Gives the direction of travel.
        axis: AxisFrom,
    },
    /// One screws into the other.
    Screws {
        #[schemars(length(min = 2, max = 2))]
        parts: Vec<String>,
        axis: AxisFrom,
        /// Travel per full turn; negative for a left-hand thread.
        lead_mm: f64,
    },
    /// A ball in a socket.
    Swivels {
        #[schemars(length(min = 2, max = 2))]
        parts: Vec<String>,
        /// The face of the ball or its socket.
        ball: AxisFrom,
    },
    /// Two faces of different parts stay in contact and may roll, slide and
    /// tilt on each other: a cam, a wedge, a lever nose or a latch.
    RestsAgainst { face: AxisFrom, other: AxisFrom },
    /// Parts that move as one piece.
    Fixed {
        #[schemars(length(min = 2, max = 64))]
        parts: Vec<String>,
    },
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// What happens in this step, such as `Lid swings open`. At most 60 characters.
    #[schemars(length(min = 1, max = 60))]
    pub label: String,
    /// Movements that happen at the same time.
    #[schemars(length(min = 1, max = 8))]
    pub moves: Vec<Move>,
    /// How long the step plays, 0.2 to 20 seconds. Omit for a natural speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
}
/// Geometry that gives an axis: a round face or circular edge gives its center
/// line, a flat face its outward normal, a straight edge its direction.
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct AxisFrom {
    pub instance_id: String,
    /// `face:<index>` or `edge:<index>` of the current revision.
    pub entity_id: String,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Move {
    /// Drive a joint the model defines. Everything it carries or is linked to moves too.
    Joint {
        joint_id: String,
        /// Target in the joint's own unit from get_motion: m, or rad.
        to: f64,
    },
    /// Turn and slide parts along an axis of the model. Use both for a screw.
    Axis {
        /// Every instance_id that moves, including parts carried along.
        #[schemars(length(min = 1, max = 256))]
        parts: Vec<String>,
        axis: AxisFrom,
        /// Right-handed about the axis direction in the reply; negative turns back.
        #[serde(default)]
        turn_deg: f64,
        /// Along the axis direction in the reply; negative goes the other way.
        #[serde(default)]
        slide_mm: f64,
    },
}

/// What the viewer plays. Poses are in the model frame, for moved parts only.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Plan {
    pub id: String,
    pub workspace_id: String,
    pub revision: String,
    pub title: String,
    pub assumed: bool,
    pub duration_s: f64,
    pub steps: Vec<PlanStep>,
    pub frames: Vec<Frame>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct PlanStep {
    pub label: String,
    pub start_s: f64,
    pub end_s: f64,
    pub axes: Vec<Line>,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, Debug)]
pub struct Line {
    pub point_mm: [f64; 3],
    pub direction: [f64; 3],
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Frame {
    pub time_s: f64,
    pub poses: BTreeMap<String, Pose>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowMotionReply {
    pub workspace_id: String,
    pub revision: String,
    /// Link target that plays the motion again; write it in the reply.
    pub link: String,
    pub duration_s: f64,
    /// True when any movement is yours rather than a joint the model defines.
    pub assumed: bool,
    /// Always false: this shows movement and does not look for contact.
    pub collisions_checked: bool,
    pub steps: Vec<StepReply>,
    /// Parts that touched a moving part but stayed where they were. If they
    /// are really joined, the movement shown is wrong: call find_connections
    /// and show it again with connections.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_behind: Vec<LeftBehind>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepReply {
    pub label: String,
    /// The axis each move used, in the order given.
    pub axes: Vec<Line>,
    /// Where parts ended up relative to the start of the step.
    pub moved: Vec<Moved>,
    /// Joints that stopped before their target, with the value they reached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped_early: Vec<StoppedJoint>,
    /// Set when the connections blocked the rest of the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Blocked>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Blocked {
    /// How much of the step was shown, 0 to 1.
    pub shown: f64,
    pub reason: String,
}
/// Two parts that touch, of which only the first one moved.
#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LeftBehind {
    pub moved: String,
    pub stayed: String,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct FindConnections {
    pub workspace_id: String,
    pub revision: String,
    /// Where to start, such as the lever the user asks about. Parts connected
    /// to these are followed too.
    #[schemars(length(min = 1, max = 16))]
    pub instance_ids: Vec<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindConnectionsReply {
    pub workspace_id: String,
    pub revision: String,
    /// Suggestions from faces that touch now, nearest to the given parts first.
    /// Copy the ones that are right into show_motion.
    pub connections: Vec<Connection>,
    /// True when the model has more connections than are listed.
    pub more: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Moved {
    pub instance_id: String,
    /// Change of the part's center in the model frame.
    pub center_mm: [f64; 3],
    pub turned_deg: f64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StoppedJoint {
    pub joint_id: String,
    pub requested: f64,
    pub reached: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acknowledgment {
    workspace_id: String,
    revision: String,
}

/// An axis in a part's own frame, or `None` when the geometry has no single one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Axis {
    pub point: DVec3,
    pub direction: DVec3,
}
/// The least- and most-varying directions of weighted samples, with variances.
fn spread(samples: &[(DVec3, f64)]) -> Option<([f64; 3], [DVec3; 3])> {
    let total: f64 = samples.iter().map(|(_, weight)| weight).sum();
    if total <= 0. {
        return None;
    }
    let mean = samples.iter().map(|(v, w)| *v * *w).sum::<DVec3>() / total;
    let mut m = DMat3::ZERO;
    for (value, weight) in samples {
        let d = *value - mean;
        m += DMat3::from_cols(d * d.x, d * d.y, d * d.z) * (*weight / total);
    }
    let eigen = Matrix3::from_column_slice(&m.to_cols_array()).symmetric_eigen();
    let mut order = [0, 1, 2];
    order.sort_by(|a, b| eigen.eigenvalues[*a].total_cmp(&eigen.eigenvalues[*b]));
    Some((
        order.map(|i| eigen.eigenvalues[i].max(0.)),
        order.map(|i| DVec3::from_slice(eigen.eigenvectors.column(i).as_slice()).normalize()),
    ))
}
/// A line has no sign of its own: point it along its largest component.
fn canonical(direction: DVec3) -> DVec3 {
    let a = direction.abs();
    let largest = if a.x >= a.y - 1e-9 && a.x >= a.z - 1e-9 {
        direction.x
    } else if a.y >= a.z - 1e-9 {
        direction.y
    } else {
        direction.z
    };
    if largest < 0. { -direction } else { direction }
}
/// The center line, along `direction`, of points on a surface of revolution
/// whose squared radius is quadratic along it: cylinders, cones and circles.
fn center_line(points: &[DVec3], direction: DVec3) -> Option<Axis> {
    let mean = points.iter().sum::<DVec3>() / points.len() as f64;
    let size = points
        .iter()
        .map(|p| p.distance(mean))
        .fold(0.0_f64, f64::max);
    if size <= 1e-9 {
        return None;
    }
    let u = direction.any_orthonormal_vector();
    let v = direction.cross(u);
    let local: Vec<DVec3> = points
        .iter()
        .map(|p| {
            let d = (*p - mean) / size;
            DVec3::new(d.dot(u), d.dot(v), d.dot(direction))
        })
        .collect();
    let rows = DMatrix::from_fn(local.len(), 5, |row, column| {
        let p = local[row];
        [2. * p.x, 2. * p.y, 1., p.z, p.z * p.z][column]
    });
    let values = DVector::from_iterator(local.len(), local.iter().map(|p| p.x * p.x + p.y * p.y));
    // Normal equations keep the solve small however fine the mesh is.
    let fit = (rows.transpose() * &rows)
        .svd(true, true)
        .solve(&(rows.transpose() * values), 1e-9)
        .ok()?;
    let center = DVec3::new(fit[0], fit[1], 0.);
    let fits = local.iter().all(|p| {
        let measured = DVec3::new(p.x, p.y, 0.).distance(center);
        let expected = fit[2] + fit[3] * p.z + fit[4] * p.z * p.z + center.length_squared();
        (measured - expected.max(0.).sqrt()).abs() <= 0.01 * measured.max(0.05)
    });
    (fits && center.length() < 1e3).then(|| Axis {
        point: mean + (u * center.x + v * center.y) * size,
        direction: canonical(direction),
    })
}
/// The axis of a face from its triangles' corners.
pub(crate) fn face_axis(corners: &[DVec3]) -> Option<Axis> {
    let mut normals = Vec::with_capacity(corners.len() / 3);
    let mut center = DVec3::ZERO;
    for t in corners.chunks_exact(3) {
        let cross = (t[1] - t[0]).cross(t[2] - t[0]);
        let twice = cross.length();
        if twice > 1e-12 {
            normals.push((cross / twice, twice));
            center += (t[0] + t[1] + t[2]) / 3. * twice;
        }
    }
    let total: f64 = normals.iter().map(|(_, weight)| weight).sum();
    if total <= 0. {
        return None;
    }
    let mean = normals
        .iter()
        .map(|(n, w)| *n * *w)
        .sum::<DVec3>()
        .normalize_or_zero();
    if mean != DVec3::ZERO && normals.iter().all(|(n, _)| n.dot(mean) >= 0.9998) {
        return Some(Axis {
            point: center / total,
            direction: mean,
        });
    }
    // Normals of a cylinder or cone keep one angle to the axis, so they do not
    // vary along it. A sphere's or a freeform face's vary every way.
    let (variance, directions) = spread(&normals)?;
    if variance[0] > 1e-3 * variance[2] || variance[1] < 1e-6 {
        return None;
    }
    center_line(corners, directions[0])
}
/// The axis of an edge from the ends of its segments.
pub(crate) fn edge_axis(points: &[DVec3]) -> Option<Axis> {
    let samples: Vec<_> = points.iter().map(|p| (*p, 1.)).collect();
    let (variance, directions) = spread(&samples)?;
    if variance[2] <= 1e-18 {
        return None;
    }
    if variance[1] <= 1e-8 * variance[2] {
        return Some(Axis {
            point: points.iter().sum::<DVec3>() / points.len() as f64,
            direction: canonical(directions[2]),
        });
    }
    if variance[0] > 1e-8 * variance[2] {
        return None;
    }
    center_line(points, directions[0])
}

fn transform(pose: &Pose) -> DAffine3 {
    DAffine3::from_rotation_translation(
        DQuat::from_array(pose.quaternion).normalize(),
        DVec3::from_array(pose.position),
    )
}
fn pose(transform: DAffine3) -> Pose {
    let (_, rotation, translation) = transform.to_scale_rotation_translation();
    Pose {
        position: translation.to_array(),
        quaternion: rotation.normalize().to_array(),
    }
}
/// `fraction` of a turn and slide about a world axis.
fn about(axis: Axis, turn_deg: f64, slide_mm: f64, fraction: f64) -> DAffine3 {
    DAffine3::from_translation(axis.point + axis.direction * (slide_mm * fraction))
        * DAffine3::from_quat(DQuat::from_axis_angle(
            axis.direction,
            (turn_deg * fraction).to_radians(),
        ))
        * DAffine3::from_translation(-axis.point)
}

fn check(args: &ShowMotion) -> Result<()> {
    let text = |label: &str, what: &str| {
        if label.trim().is_empty()
            || label.chars().count() > 60
            || label.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "{what} needs 1 to 60 characters on one line"
            )));
        }
        Ok(())
    };
    text(&args.title, "The title")?;
    if !(1..=12).contains(&args.steps.len()) {
        return Err(invalid("Show 1 to 12 steps"));
    }
    if args.connections.len() > MAX_CONNECTIONS || args.still.len() > 256 {
        return Err(invalid("Give at most 64 connections and 256 still parts"));
    }
    if !args.connections.is_empty() && args.still.is_empty() {
        return Err(invalid(
            "List at least one part in `still`: the part that stays in place while the others move",
        ));
    }
    if args.connections.is_empty() && !args.still.is_empty() {
        return Err(invalid(
            "`still` only applies together with `connections`; without them only the named parts move",
        ));
    }
    for connection in &args.connections {
        let bad = match connection {
            Connection::Turns { parts, .. }
            | Connection::Slides { parts, .. }
            | Connection::Swivels { parts, .. } => parts.len() != 2,
            Connection::Screws { parts, lead_mm, .. } => {
                if !lead_mm.is_finite() || *lead_mm == 0. || lead_mm.abs() > MAX_SLIDE_MM {
                    return Err(invalid("lead_mm is the travel per turn and cannot be 0"));
                }
                parts.len() != 2
            }
            Connection::RestsAgainst { .. } => false,
            Connection::Fixed { parts } => {
                if !(2..=64).contains(&parts.len()) {
                    return Err(invalid("A fixed connection names 2 to 64 parts"));
                }
                false
            }
        };
        if bad {
            return Err(invalid("A connection names exactly two parts"));
        }
    }
    for step in &args.steps {
        text(&step.label, "Each step label")?;
        if !(1..=8).contains(&step.moves.len()) {
            return Err(invalid("Each step needs 1 to 8 moves"));
        }
        if step.seconds.is_some_and(|s| !(0.2..=20.).contains(&s)) {
            return Err(invalid("A step plays for 0.2 to 20 seconds"));
        }
        for movement in &step.moves {
            match movement {
                Move::Joint { to, .. } if !to.is_finite() => {
                    return Err(invalid("Joint targets must be finite"));
                }
                Move::Axis {
                    turn_deg, slide_mm, ..
                } => {
                    let bounded = |v: f64, limit: f64| v.is_finite() && v.abs() <= limit;
                    if !bounded(*turn_deg, MAX_TURN_DEG) || !bounded(*slide_mm, MAX_SLIDE_MM) {
                        return Err(invalid(
                            "Turn at most 7200 degrees and slide at most 100000 mm in one move",
                        ));
                    }
                    if *turn_deg == 0. && *slide_mm == 0. {
                        return Err(invalid(
                            "Give each axis move a turn_deg, a slide_mm or both",
                        ));
                    }
                }
                Move::Joint { .. } if !args.connections.is_empty() => {
                    return Err(invalid(
                        "Use either joint moves or connections: a joint already moves what the model says it carries",
                    ));
                }
                Move::Joint { .. } => {}
            }
        }
    }
    Ok(())
}

/// The model at the start: its mechanism, and what the moves can refer to.
pub(crate) struct Scene {
    pub mechanism: Mechanism,
    /// Part centers in their own frames, for reporting.
    pub centers: BTreeMap<String, DVec3>,
    pub axes: BTreeMap<(String, String), Axis>,
    /// Faces that connections rest on or swivel about.
    pub surfaces: BTreeMap<(String, String), Surface>,
}
fn key(face: &AxisFrom) -> (String, String) {
    (face.instance_id.clone(), face.entity_id.clone())
}
/// The request's connections with their geometry, in the starting pose.
fn linkage(args: &ShowMotion, scene: &Scene, rest: &linkage::Poses) -> Result<Linkage> {
    let place = |from: &AxisFrom| -> Result<Axis> {
        let axis = scene.axes[&key(from)];
        let pose = rest
            .get(&from.instance_id)
            .ok_or_else(|| invalid(format!("The model has no part `{}`", from.instance_id)))?;
        Ok(Axis {
            point: pose.transform_point3(axis.point),
            direction: pose.transform_vector3(axis.direction).normalize(),
        })
    };
    let two = |parts: &[String]| [parts[0].clone(), parts[1].clone()];
    let mut links = Vec::new();
    let mut fixed = Vec::new();
    for connection in &args.connections {
        links.push(match connection {
            Connection::Turns { parts, axis } => (two(parts), Link::Turns(place(axis)?)),
            Connection::Slides { parts, axis } => (two(parts), Link::Slides(place(axis)?)),
            Connection::Screws {
                parts,
                axis,
                lead_mm,
            } => (two(parts), Link::Screws(place(axis)?, *lead_mm)),
            Connection::Swivels { parts, ball } => {
                let surface = &scene.surfaces[&key(ball)];
                if !matches!(surface.shape, Shape::Ball { .. }) {
                    return Err(invalid(format!(
                        "`{}` of `{}` is not part of a ball",
                        ball.entity_id, ball.instance_id
                    )));
                }
                let pose = rest.get(&ball.instance_id).ok_or_else(|| {
                    invalid(format!("The model has no part `{}`", ball.instance_id))
                })?;
                let center = pose.transform_point3(surface.point);
                (two(parts), Link::Swivels(center))
            }
            Connection::RestsAgainst { face, other } => (
                [face.instance_id.clone(), other.instance_id.clone()],
                Link::Rests(Box::new([
                    scene.surfaces[&key(face)].clone(),
                    scene.surfaces[&key(other)].clone(),
                ])),
            ),
            Connection::Fixed { parts } => {
                fixed.push(parts.clone());
                continue;
            }
        });
    }
    Linkage::new(links, fixed, args.still.iter().cloned().collect(), rest)
}
struct Planned {
    steps: Vec<PlanStep>,
    frames: Vec<Frame>,
    replies: Vec<StepReply>,
    assumed: bool,
}
/// Poses of every part: the mechanism's, moved on by the axis moves so far.
fn posed(
    evaluation: &Evaluation,
    offsets: &BTreeMap<String, DAffine3>,
) -> BTreeMap<String, DAffine3> {
    evaluation
        .poses
        .iter()
        .map(|(id, base)| {
            let base = transform(base);
            let moved = offsets.get(id).map_or(base, |offset| *offset * base);
            (id.clone(), moved)
        })
        .collect()
}
fn plan(args: &ShowMotion, scene: Scene) -> Result<Planned> {
    let mut offsets = BTreeMap::<String, DAffine3>::new();
    let mut current = posed(&scene.mechanism.evaluate()?, &offsets);
    let rest = current.clone();
    let mut linkage = if args.connections.is_empty() {
        None
    } else {
        Some(linkage(args, &scene, &rest)?)
    };
    let Scene {
        mut mechanism,
        centers,
        axes,
        ..
    } = scene;
    let mut frames = vec![(0., current.clone())];
    let (mut steps, mut replies) = (Vec::new(), Vec::new());
    let mut assumed = false;
    let mut time = 0.;
    for step in &args.steps {
        let before = current.clone();
        let evaluation = mechanism.evaluate()?;
        let mut samples = 1_usize;
        let mut lines = Vec::new();
        let mut turns = Vec::new();
        let mut drives = Vec::new();
        for movement in &step.moves {
            match movement {
                Move::Joint { joint_id, to } => {
                    let joint = evaluation
                        .joints
                        .iter()
                        .find(|joint| &joint.id == joint_id)
                        .ok_or_else(|| {
                            invalid(format!(
                                "The model has no joint `{joint_id}`; get_motion lists them"
                            ))
                        })?;
                    if !joint.drivable {
                        return Err(invalid(format!(
                            "`{joint_id}` cannot be driven; drive the joint it follows"
                        )));
                    }
                    let turn = if joint.unit == "rad" {
                        (to - joint.coordinate).to_degrees().abs()
                    } else {
                        0.
                    };
                    if turn > MAX_TURN_DEG {
                        return Err(invalid("Turn at most 7200 degrees in one move"));
                    }
                    samples = samples
                        .max(JOINT_SAMPLES)
                        .max((turn / TURN_STEP_DEG).ceil() as usize);
                    lines.push(Line {
                        point_mm: joint.origin_mm,
                        direction: joint.axis_world,
                    });
                    drives.push((joint_id, joint.coordinate, *to, joint.unit.clone()));
                }
                Move::Axis {
                    parts,
                    axis,
                    turn_deg,
                    slide_mm,
                } => {
                    assumed = true;
                    let unique: BTreeSet<_> = parts.iter().collect();
                    for part in &unique {
                        if !before.contains_key(*part) {
                            return Err(invalid(format!(
                                "The model has no part `{part}`; use instance_id from get_project"
                            )));
                        }
                    }
                    if unique.is_empty() {
                        return Err(invalid("Each axis move needs at least one part"));
                    }
                    let local = axes[&(axis.instance_id.clone(), axis.entity_id.clone())];
                    let carrier = before[&axis.instance_id];
                    let world = Axis {
                        point: carrier.transform_point3(local.point),
                        direction: carrier.transform_vector3(local.direction).normalize(),
                    };
                    samples = samples.max((turn_deg.abs() / TURN_STEP_DEG).ceil() as usize);
                    lines.push(Line {
                        point_mm: world.point.to_array(),
                        direction: world.direction.to_array(),
                    });
                    turns.push((unique, world, *turn_deg, *slide_mm));
                }
            }
        }
        if linkage.is_some() {
            samples = samples.max(JOINT_SAMPLES);
        }
        if (frames.len() + samples) * rest.len() > MAX_POSES {
            return Err(invalid(
                "This motion is too long for a model with this many parts; show fewer turns or steps",
            ));
        }
        let seconds = step.seconds.unwrap_or_else(|| {
            let most = turns
                .iter()
                .map(|(_, _, turn, _)| turn.abs())
                .fold(0.0_f64, f64::max);
            DEFAULT_SECONDS.max(most / 180.).min(12.)
        });
        let start_offsets = offsets.clone();
        let mut reached = BTreeMap::new();
        let mut blocked = None;
        let mut end = time + seconds;
        if let Some(linkage) = &mut linkage {
            let drives: Vec<Drive> = turns
                .iter()
                .map(|(parts, axis, turn, slide)| Drive {
                    parts: parts.iter().map(|part| (*part).clone()).collect(),
                    axis: *axis,
                    turn_rad: turn.to_radians(),
                    slide_mm: *slide,
                })
                .collect();
            let stop = linkage.run(&before, &centers, &drives, samples, |fraction, poses| {
                current.extend(poses.iter().map(|(id, pose)| (id.clone(), *pose)));
                frames.push((time + seconds * fraction, current.clone()));
            })?;
            if let Some(stop) = stop {
                end = time + seconds * stop.fraction;
                blocked = Some(Blocked {
                    shown: (stop.fraction * 1000.).round() / 1000.,
                    reason: stop.reason,
                });
            }
            samples = 0;
        }
        for sample in 1..=samples {
            let fraction = sample as f64 / samples as f64;
            for (joint, from, to, unit) in &drives {
                let target = from + (to - from) * fraction;
                let (applied, _) = mechanism.set_pose_cancel(joint, target, unit, None)?;
                reached.insert(*joint, applied);
            }
            offsets = start_offsets.clone();
            for (parts, axis, turn, slide) in &turns {
                let moved = about(*axis, *turn, *slide, fraction);
                for part in parts {
                    let offset = offsets.entry((*part).clone()).or_insert(DAffine3::IDENTITY);
                    *offset = moved * *offset;
                }
            }
            current = posed(&mechanism.evaluate()?, &offsets);
            frames.push((time + seconds * fraction, current.clone()));
        }
        let round = |v: f64| (v * 1000.).round() / 1000. + 0.;
        let moved = current
            .iter()
            .filter_map(|(id, after)| {
                let start = &before[id];
                let center = centers.get(id).copied().unwrap_or_default();
                let shift = after.transform_point3(center) - start.transform_point3(center);
                let turned = DQuat::from_mat3(&DMat3::from(after.matrix3))
                    .angle_between(DQuat::from_mat3(&DMat3::from(start.matrix3)))
                    .to_degrees();
                (!after.abs_diff_eq(*start, 1e-9)).then(|| Moved {
                    instance_id: id.clone(),
                    center_mm: shift.to_array().map(round),
                    turned_deg: round(turned),
                })
            })
            .collect();
        replies.push(StepReply {
            label: step.label.clone(),
            axes: lines.clone(),
            moved,
            stopped_early: drives
                .iter()
                .filter(|(joint, _, to, _)| (reached[*joint] - to).abs() > 1e-6)
                .map(|(joint, _, to, _)| StoppedJoint {
                    joint_id: (*joint).clone(),
                    requested: *to,
                    reached: reached[*joint],
                })
                .collect(),
            blocked,
        });
        steps.push(PlanStep {
            label: step.label.clone(),
            start_s: time,
            end_s: end,
            axes: lines,
        });
        time = end;
    }
    let moving: BTreeSet<String> = rest
        .iter()
        .filter(|(id, start)| {
            frames
                .iter()
                .any(|(_, poses)| !poses[*id].abs_diff_eq(**start, 1e-9))
        })
        .map(|(id, _)| id.clone())
        .collect();
    if moving.is_empty() {
        return Err(invalid(
            "Nothing moves; the joints are already at these targets",
        ));
    }
    Ok(Planned {
        steps,
        frames: frames
            .into_iter()
            .map(|(time_s, poses)| Frame {
                time_s,
                poses: poses
                    .into_iter()
                    .filter(|(id, _)| moving.contains(id))
                    .map(|(id, value)| (id, pose(value)))
                    .collect(),
            })
            .collect(),
        replies,
        assumed,
    })
}

fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The movements the user can play on a model.
#[derive(Serialize, Debug)]
pub struct MotionList {
    pub workspace_id: String,
    pub revision: String,
    pub motions: Vec<ListedMotion>,
}
#[derive(Serialize, Debug, PartialEq)]
pub struct ListedMotion {
    pub id: String,
    pub title: String,
    /// `saved` from show_motion, or `joint` for a joint of the model.
    pub source: &'static str,
}
const JOINT_PREFIX: &str = "joint:";
/// Faces and edges this far apart, in direction, are not the same one.
const MATCH_ANGLE_DEG: f64 = 30.;
/// How far geometry without a shared feature label may have moved, and how
/// far a free slide travels, as parts of the size of the part or model.
const UNLABELED_SHIFT: f64 = 0.1;
const FREE_SLIDE_SHARE: f64 = 0.25;

/// What `show_motion` saves. Face and edge ids only mean something in the
/// revision they were made for, so their geometry is kept to find them again.
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct SavedMotion {
    request: ShowMotion,
    /// Milliseconds since the Unix epoch.
    saved_at: u64,
    anchors: Vec<Anchor>,
    /// The user removed it from the menu. Links to it still play.
    #[serde(default)]
    hidden: bool,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Anchor {
    reference: AxisFrom,
    labels: Vec<String>,
    geometry: Geometry,
    /// Distance to the nearest face or edge that could be mistaken for this
    /// one, among all of them and among those sharing a label.
    spacing: Option<f64>,
    label_spacing: Option<f64>,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Flat,
    Round,
    Ball,
    Line,
    Circle,
}
/// Measured in the part's own frame.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
struct Geometry {
    kind: Kind,
    position: [f64; 3],
    /// Zero for a ball.
    direction: [f64; 3],
    radius: Option<f64>,
    /// Whether a round or ball face is a hole rather than a boss.
    hollow: Option<bool>,
}
struct Candidate {
    id: String,
    labels: Vec<String>,
    geometry: Geometry,
}
/// What a request needs a face or edge for.
#[derive(Clone, Copy, Default)]
struct Uses {
    axis: bool,
    surface: bool,
}
fn geometry(entity_id: &str, points: &[DVec3]) -> Option<Geometry> {
    let new = |kind, position: DVec3, direction: DVec3, radius, hollow| Geometry {
        kind,
        position: position.to_array(),
        direction: direction.to_array(),
        radius,
        hollow,
    };
    if entity_id.starts_with("face:") {
        let Some(surface) = Surface::measure(points) else {
            // A cone has a center line but no single radius.
            let axis = face_axis(points)?;
            return Some(new(Kind::Round, axis.point, axis.direction, None, None));
        };
        let (point, direction) = (surface.point, surface.direction);
        return Some(match surface.shape {
            Shape::Flat => new(Kind::Flat, point, direction, None, None),
            Shape::Round { radius, hollow } => {
                new(Kind::Round, point, direction, Some(radius), Some(hollow))
            }
            Shape::Ball { radius, hollow } => {
                new(Kind::Ball, point, DVec3::ZERO, Some(radius), Some(hollow))
            }
        });
    }
    let axis = edge_axis(points)?;
    let samples: Vec<_> = points.iter().map(|p| (*p, 1.)).collect();
    let (variance, _) = spread(&samples)?;
    if variance[1] <= 1e-8 * variance[2] {
        return Some(new(Kind::Line, axis.point, axis.direction, None, None));
    }
    let radius = points
        .iter()
        .map(|p| (*p - axis.point).cross(axis.direction).length())
        .sum::<f64>()
        / points.len() as f64;
    Some(new(
        Kind::Circle,
        axis.point,
        axis.direction,
        Some(radius),
        None,
    ))
}
/// How well two directions agree. A flat face points outward; a line has no sign.
fn agreement(a: &Geometry, b: &Geometry) -> f64 {
    let dot = DVec3::from_array(a.direction).dot(DVec3::from_array(b.direction));
    match a.kind {
        Kind::Flat => dot,
        Kind::Ball => 1.,
        _ => dot.abs(),
    }
}
fn could_be(anchor: &Geometry, other: &Geometry) -> bool {
    anchor.kind == other.kind
        && anchor.hollow == other.hollow
        && agreement(anchor, other) >= MATCH_ANGLE_DEG.to_radians().cos()
}
fn distance(a: &Geometry, b: &Geometry) -> f64 {
    DVec3::from_array(a.position).distance(DVec3::from_array(b.position))
        + (a.radius.unwrap_or(0.) - b.radius.unwrap_or(0.)).abs()
}
/// Whether two faces or edges do the same job, like the pieces of one bore.
fn same_job(a: &Geometry, b: &Geometry, uses: Uses) -> bool {
    if a.kind != b.kind || a.hollow != b.hollow {
        return false;
    }
    let between = DVec3::from_array(b.position) - DVec3::from_array(a.position);
    let along = DVec3::from_array(a.direction);
    let parallel = agreement(a, b) >= 0.9998;
    let axis = !uses.axis || parallel && between.cross(along).length() <= 0.02;
    let same_radius = match (a.radius, b.radius) {
        (Some(a), Some(b)) => (a - b).abs() <= 0.01 * a.max(b),
        (a, b) => a == b,
    };
    let surface = !uses.surface
        || match a.kind {
            Kind::Flat => parallel && between.dot(along).abs() <= 0.01,
            Kind::Round => parallel && same_radius && between.cross(along).length() <= 0.02,
            Kind::Ball => same_radius && between.length() <= 0.02,
            Kind::Line | Kind::Circle => true,
        };
    axis && surface
}
fn shared(a: &[String], b: &[String]) -> usize {
    a.iter().filter(|label| b.contains(label)).count()
}
fn anchor(reference: &AxisFrom, uses: Uses, candidates: &[Candidate]) -> Option<Anchor> {
    let own = candidates.iter().find(|c| c.id == reference.entity_id)?;
    let nearest = |labeled: bool| {
        candidates
            .iter()
            .filter(|c| !labeled || shared(&own.labels, &c.labels) > 0)
            .filter(|c| could_be(&own.geometry, &c.geometry))
            .filter(|c| !same_job(&own.geometry, &c.geometry, uses))
            .map(|c| distance(&own.geometry, &c.geometry))
            .min_by(f64::total_cmp)
    };
    Some(Anchor {
        reference: reference.clone(),
        labels: own.labels.clone(),
        geometry: own.geometry,
        spacing: nearest(false),
        label_spacing: nearest(true),
    })
}
/// The one face or edge the anchor now is, or `None` when that is not clear.
/// `size` is the diagonal of the part's box.
fn find_again<'a>(
    anchor: &Anchor,
    uses: Uses,
    candidates: &'a [Candidate],
    size: f64,
) -> Option<&'a Candidate> {
    let fitting: Vec<_> = candidates
        .iter()
        .filter(|c| could_be(&anchor.geometry, &c.geometry))
        .collect();
    let most = fitting
        .iter()
        .map(|c| shared(&anchor.labels, &c.labels))
        .max()?;
    let pool: Vec<_> = fitting
        .into_iter()
        .filter(|c| shared(&anchor.labels, &c.labels) == most)
        .collect();
    // A longer bore can move its center past a neighboring bore without
    // changing the axis. Likewise, trimming a contact face preserves its plane.
    // Prefer equivalent geometry within the strongest feature matches.
    let from = |c: &Candidate| {
        // Check both centers so a slight tilt over a long span still counts.
        if same_job(&anchor.geometry, &c.geometry, uses)
            && same_job(&c.geometry, &anchor.geometry, uses)
        {
            0.
        } else {
            distance(&anchor.geometry, &c.geometry)
        }
    };
    let best = *pool.iter().min_by(|a, b| from(a).total_cmp(&from(b)))?;
    let near = from(best);
    let next = pool
        .iter()
        .filter(|c| !same_job(&best.geometry, &c.geometry, uses))
        .map(|c| from(c))
        .min_by(f64::total_cmp);
    // Half way to a look-alike, it can no longer be told which one this is.
    let reach = if most > 0 {
        anchor.label_spacing.map_or(size, |spacing| spacing / 2.)
    } else {
        anchor
            .spacing
            .map_or(f64::INFINITY, |spacing| spacing / 2.)
            .min(UNLABELED_SHIFT * size)
    };
    let clear = next.is_none_or(|next| next > (2. * near).max(near + 0.05));
    (near <= reach + 0.01 && clear).then_some(best)
}
/// Every face and edge a request refers to, once.
fn references(args: &ShowMotion) -> Vec<(AxisFrom, Uses)> {
    let mut found: Vec<(AxisFrom, Uses)> = Vec::new();
    let mut add = |from: &AxisFrom, surface: bool| {
        let at = found
            .iter()
            .position(|(known, _)| known == from)
            .unwrap_or_else(|| {
                found.push((from.clone(), Uses::default()));
                found.len() - 1
            });
        found[at].1.surface |= surface;
        found[at].1.axis |= !surface;
    };
    for movement in args.steps.iter().flat_map(|step| &step.moves) {
        if let Move::Axis { axis, .. } = movement {
            add(axis, false);
        }
    }
    for connection in &args.connections {
        match connection {
            Connection::Turns { axis, .. }
            | Connection::Slides { axis, .. }
            | Connection::Screws { axis, .. } => add(axis, false),
            Connection::Swivels { ball, .. } => add(ball, true),
            Connection::RestsAgainst { face, other } => {
                add(face, true);
                add(other, true);
            }
            Connection::Fixed { .. } => {}
        }
    }
    found
}
/// Where a reference is now, and whether its direction came out reversed.
type Found = BTreeMap<(String, String), (String, bool)>;
fn retarget(args: &mut ShowMotion, found: &Found) {
    let point = |from: &mut AxisFrom| {
        let Some((entity_id, reversed)) = found.get(&key(from)) else {
            return false;
        };
        from.entity_id.clone_from(entity_id);
        *reversed
    };
    for movement in args.steps.iter_mut().flat_map(|step| &mut step.moves) {
        if let Move::Axis {
            axis,
            turn_deg,
            slide_mm,
            ..
        } = movement
            && point(axis)
        {
            (*turn_deg, *slide_mm) = (-*turn_deg, -*slide_mm);
        }
    }
    for connection in &mut args.connections {
        match connection {
            Connection::Turns { axis, .. }
            | Connection::Slides { axis, .. }
            | Connection::Screws { axis, .. } => {
                point(axis);
            }
            Connection::Swivels { ball, .. } => {
                point(ball);
            }
            Connection::RestsAgainst { face, other } => {
                point(face);
                point(other);
            }
            Connection::Fixed { .. } => {}
        }
    }
}
fn reconcile_parts(args: &mut ShowMotion, model: &Value) -> Result<()> {
    // A stationary bystander can disappear without changing the linkage.
    // Parts also used by moves, connections or geometry remain mandatory.
    args.still.retain(|id| find_part(model, id).is_some());
    if !args.connections.is_empty() && args.still.is_empty() {
        return Err(changed_too_much().with_details(json!({"reason":"no_stationary_parts"})));
    }
    let mut ids: Vec<&String> = Vec::new();
    for movement in args.steps.iter().flat_map(|step| &step.moves) {
        if let Move::Axis { parts, .. } = movement {
            ids.extend(parts);
        }
    }
    for connection in &args.connections {
        match connection {
            Connection::Turns { parts, .. }
            | Connection::Slides { parts, .. }
            | Connection::Screws { parts, .. }
            | Connection::Swivels { parts, .. }
            | Connection::Fixed { parts } => ids.extend(parts),
            Connection::RestsAgainst { .. } => {}
        }
    }
    if let Some(id) = ids.into_iter().find(|id| find_part(model, id).is_none()) {
        return Err(changed_too_much().with_details(json!({"missing_part":id})));
    }
    Ok(())
}
fn find_part<'a>(model: &'a Value, instance_id: &str) -> Option<&'a Value> {
    model["parts"]
        .as_array()?
        .iter()
        .find(|part| part["instance_id"] == instance_id)
}
fn changed_too_much() -> Error {
    Error::domain(
        "STALE_ENTITY",
        "The model changed too much for this movement. Ask the assistant to show it again.",
    )
}
/// Saved files from before anchors hold only the request.
fn read_saved(bytes: &[u8], modified: u64) -> Option<SavedMotion> {
    serde_json::from_slice(bytes).ok().or_else(|| {
        Some(SavedMotion {
            request: serde_json::from_slice(bytes).ok()?,
            saved_at: modified,
            anchors: Vec::new(),
            hidden: false,
        })
    })
}
/// Every saved movement of a workspace, hidden ones too, by id.
fn read_folder(folder: &std::path::Path, workspace: &str) -> Result<Vec<(String, SavedMotion)>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    Ok(entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = path.file_stem()?.to_str()?;
            if !valid_id(id) || path.extension()? != "json" {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .map_or(0, millis);
            let saved = read_saved(&std::fs::read(&path).ok()?, modified)?;
            (saved.request.workspace_id == workspace).then(|| (id.to_owned(), saved))
        })
        .collect())
}
/// Movements with the same key are one entry of the menu.
fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}
fn millis(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}
/// Newest first, one for each title.
fn newest(mut saved: Vec<(u64, String, String)>) -> Vec<ListedMotion> {
    saved.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut titles = BTreeSet::new();
    saved
        .into_iter()
        .filter(|(_, _, title)| titles.insert(title_key(title)))
        .map(|(_, id, title)| ListedMotion {
            id,
            title,
            source: "saved",
        })
        .collect()
}
fn joint_title(id: &str) -> String {
    let bare = ["joint:", "joint_", "joint-"]
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix))
        .unwrap_or(id);
    let words = bare
        .split(|c: char| c.is_whitespace() || c.is_control() || "_-.:/".contains(c))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut letters = words.chars();
    letters.next().map_or_else(
        || "Joint".to_owned(),
        |first| first.to_uppercase().chain(letters).take(60).collect(),
    )
}
/// A joint played through its range, from where it is now. `slide_m` is how
/// far a slide without limits goes. `None` when it cannot move.
fn joint_request(
    workspace: &str,
    revision: &str,
    joint: &JointState,
    slide_m: f64,
) -> Option<ShowMotion> {
    if !joint.drivable || joint.kind == "fixed" {
        return None;
    }
    let turns = joint.unit == "rad";
    let free_span = 2. * if turns { FREE_TURN_RAD } else { FREE_SLIDE_M };
    let limits = joint
        .limits
        .filter(|[min, max]| max - min < free_span - 1e-6);
    let start = joint.coordinate;
    let targets = match limits {
        Some([min, max]) => vec![
            ("To one end", max),
            ("To the other end", min),
            ("Back to start", start),
        ],
        None if turns => vec![("One full turn", start + std::f64::consts::TAU)],
        None => vec![("Slide out", start + slide_m), ("Slide back", start)],
    };
    let most = if turns {
        MAX_TURN_DEG.to_radians() - 1e-6
    } else {
        f64::INFINITY
    };
    let mut at = start;
    let mut steps = Vec::new();
    for (label, target) in targets {
        let to = target.clamp(at - most, at + most);
        if (to - at).abs() <= 1e-9 {
            continue;
        }
        let seconds =
            turns.then(|| ((to - at).to_degrees().abs() / 180.).clamp(DEFAULT_SECONDS, 12.));
        steps.push(Step {
            label: label.into(),
            moves: vec![Move::Joint {
                joint_id: joint.id.clone(),
                to,
            }],
            seconds,
        });
        at = to;
    }
    (!steps.is_empty()).then(|| ShowMotion {
        workspace_id: workspace.into(),
        revision: revision.into(),
        title: joint_title(&joint.id),
        steps,
        connections: vec![],
        still: vec![],
    })
}
/// The diagonal of the box around every part, in mm.
fn model_size(model: &Value, poses: &linkage::Poses) -> f64 {
    let mut ends: Option<(DVec3, DVec3)> = None;
    for part in model["parts"].as_array().into_iter().flatten() {
        let Some(pose) = part["instance_id"].as_str().and_then(|id| poses.get(id)) else {
            continue;
        };
        let Ok(bounds) = serde_json::from_value::<crate::geometry::Bounds>(part["bounds"].clone())
        else {
            continue;
        };
        for corner in 0..8 {
            let pick = |axis: usize| {
                if corner >> axis & 1 == 0 {
                    bounds.min[axis]
                } else {
                    bounds.max[axis]
                }
            };
            let at = pose.transform_point3(DVec3::new(pick(0), pick(1), pick(2)));
            let (low, high) = ends.unwrap_or((at, at));
            ends = Some((low.min(at), high.max(at)));
        }
    }
    ends.map_or(0., |(low, high)| low.distance(high))
}
fn part_size(part: &Value) -> f64 {
    serde_json::from_value::<crate::geometry::Bounds>(part["bounds"].clone()).map_or(0., |bounds| {
        DVec3::from_array(bounds.min).distance(DVec3::from_array(bounds.max))
    })
}

impl Core {
    /// Play a movement in the canvas. Nothing is saved in the project, and the
    /// model's pose stays as it is.
    pub async fn show_motion(&self, actor: &str, args: ShowMotion) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let (plan, steps, model, rest) = self.plan_motion(&args).await?;
        let left_behind = if plan.assumed {
            self.left_behind(&args, &plan, &model, rest).await?
        } else {
            vec![]
        };
        // The link names a stored request, so it stays short enough to copy
        // exactly and still plays after a restart.
        // Without anchors it still plays on this revision.
        let anchors = self.anchors(&args, &model).await.unwrap_or_default();
        let saved = SavedMotion {
            request: args.clone(),
            saved_at: millis(std::time::SystemTime::now()),
            anchors,
            // Showing a removed movement lists it again.
            hidden: false,
        };
        self.save_motion(&plan.id, &saved).await?;
        let data = self
            .views
            .request(
                &args.workspace_id,
                &args.revision,
                "show_motion",
                json!({"plan": plan}),
                self.actor_signal(actor),
            )
            .await?;
        let shown: Acknowledgment = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid show_motion acknowledgment",
            )
        })?;
        if shown.workspace_id != args.workspace_id || shown.revision != args.revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "The motion was shown on another workspace or revision",
            ));
        }
        Ok(json!(ShowMotionReply {
            link: format!("cadpad:motion/{}", plan.id),
            workspace_id: args.workspace_id,
            revision: args.revision,
            duration_s: plan.duration_s,
            assumed: plan.assumed,
            collisions_checked: false,
            steps,
            left_behind,
        }))
    }
    /// Suggest how the parts around the given ones are joined.
    pub async fn find_connections(&self, args: FindConnections) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        if !(1..=16).contains(&args.instance_ids.len()) {
            return Err(invalid("Start from 1 to 16 parts"));
        }
        let (mechanism, model) = self
            .motion_source(&args.workspace_id, &args.revision)
            .await?;
        let mut parts = Neighbors::new(self, &args.workspace_id, &args.revision, &model, {
            posed(&mechanism.evaluate()?, &BTreeMap::new())
        });
        for id in &args.instance_ids {
            parts.known(id)?;
        }
        let mut order = args.instance_ids.clone();
        let mut seen: BTreeSet<String> = order.iter().cloned().collect();
        let mut done = BTreeSet::new();
        let mut connections = Vec::new();
        let mut more = false;
        let mut at = 0;
        while at < order.len() {
            if at >= MAX_SEARCHED_PARTS || connections.len() >= MAX_CONNECTIONS {
                more = true;
                break;
            }
            let id = order[at].clone();
            done.insert(id.clone());
            for (other, found) in parts.around(&id, &done).await? {
                if seen.insert(other.clone()) {
                    order.push(other.clone());
                }
                connections.extend(
                    found
                        .into_iter()
                        .map(|found| connection(&id, &other, found)),
                );
            }
            at += 1;
        }
        // Parts that turn on one pin are hinged by it, whatever else touches.
        let on_pin: BTreeSet<[String; 2]> = connections
            .iter()
            .filter_map(|connection| match connection {
                Connection::Turns { parts, .. } => Some(parts),
                _ => None,
            })
            .flat_map(|p| [[p[0].clone(), p[1].clone()], [p[1].clone(), p[0].clone()]])
            .collect();
        connections.retain(|connection| match connection {
            Connection::Slides { parts, .. } => {
                let turns = |a: &str, b: &str| on_pin.contains(&[a.to_owned(), b.to_owned()]);
                turns(&parts[0], &parts[1])
                    || !seen
                        .iter()
                        .any(|pin| turns(&parts[0], pin) && turns(&parts[1], pin))
            }
            _ => true,
        });
        more |= connections.len() > MAX_CONNECTIONS;
        connections.truncate(MAX_CONNECTIONS);
        Ok(json!(FindConnectionsReply {
            workspace_id: args.workspace_id,
            revision: args.revision,
            connections,
            more,
        }))
    }
    /// Parts that touched a part that moved, without moving or being mentioned.
    async fn left_behind(
        &self,
        args: &ShowMotion,
        plan: &Plan,
        model: &Value,
        rest: linkage::Poses,
    ) -> Result<Vec<LeftBehind>> {
        let moved: BTreeSet<String> = plan
            .frames
            .first()
            .into_iter()
            .flat_map(|frame| frame.poses.keys().cloned())
            .collect();
        let mut parts = Neighbors::new(self, &args.workspace_id, &args.revision, model, rest);
        let mut skip = moved.clone();
        skip.extend(args.still.iter().cloned());
        let mut left = Vec::new();
        for id in moved.iter().take(MAX_SEARCHED_PARTS) {
            // Reading geometry must not cost the user an otherwise good answer.
            let Ok(found) = parts.around(id, &skip).await else {
                continue;
            };
            for (other, _) in found {
                skip.insert(other.clone());
                left.push(LeftBehind {
                    moved: id.clone(),
                    stayed: other,
                });
            }
        }
        left.truncate(24);
        Ok(left)
    }
    async fn motion_source(&self, workspace: &str, revision: &str) -> Result<(Mechanism, Value)> {
        let mut workspaces = self.workspace(workspace).await?;
        let ws = workspaces
            .get_mut(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        if ws.stored.current != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "The model changed since then; use the current revision",
            ));
        }
        let mechanism = motion::state(ws)?.mechanism.clone();
        Ok((mechanism, ws.stored.current_revision().model.clone()))
    }
    /// The motion behind a chat link or a menu item, planned again from the
    /// current revision.
    pub async fn replay_motion(&self, workspace: &str, id: &str) -> Result<Plan> {
        if let Some(joint) = id.strip_prefix(JOINT_PREFIX) {
            return self.replay_joint(workspace, joint).await;
        }
        if !valid_id(id) {
            return Err(invalid("Invalid motion link"));
        }
        let missing = || Error::domain("NOT_FOUND", "This motion is no longer available");
        let path = self.motion_path(id);
        let modified = tokio::fs::metadata(&path)
            .await
            .and_then(|metadata| metadata.modified())
            .map_or(0, millis);
        let bytes = tokio::fs::read(path).await.map_err(|_| missing())?;
        let mut saved = read_saved(&bytes, modified).ok_or_else(missing)?;
        let args = &saved.request;
        // One chat covers every model of a project, so the link may be for another tab.
        let mine = self.model_parent(workspace).await;
        let theirs = self.model_parent(&args.workspace_id).await;
        if mine.as_deref().unwrap_or(workspace) != theirs.as_deref().unwrap_or(&args.workspace_id) {
            return Err(Error::domain(
                "APP_UNAVAILABLE",
                "Open the model this motion belongs to, then play it again",
            ));
        }
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        // A file saved before anchors gets them while its revision is still here.
        if saved.anchors.is_empty()
            && !references(&saved.request).is_empty()
            && let Ok(model) = self
                .revision_model(&saved.request.workspace_id, &saved.request.revision)
                .await
            && let Ok(anchors) = self.anchors(&saved.request, &model).await
        {
            saved.anchors = anchors;
            // Only spares doing this again; playing does not depend on it.
            let _ = self.save_motion(id, &saved).await;
        }
        let current = self.latest_revision(&saved.request.workspace_id).await?;
        let mut plan = if current == saved.request.revision {
            self.plan_motion(&saved.request).await?.0
        } else {
            let request = self.moved_to(&saved, current).await?;
            match self.plan_motion(&request).await {
                Ok(planned) => planned.0,
                Err(error) if matches!(error.code(), "INVALID_PARAMETER" | "STALE_ENTITY") => {
                    return Err(changed_too_much()
                        .with_details(json!({"planning_error":error.to_string()})));
                }
                Err(error) => return Err(error),
            }
        };
        plan.id = id.to_owned();
        Ok(plan)
    }
    /// Saved movements of this model, then one for each joint it can drive.
    pub async fn list_motions(&self, workspace: &str) -> Result<MotionList> {
        let _memory = self.pin_workspace(workspace).await?;
        let saved = self.saved_motions(workspace).await?;
        let mut motions = newest(
            saved
                .into_iter()
                .filter(|(_, saved)| !saved.hidden)
                .map(|(id, saved)| (saved.saved_at, id, saved.request.title))
                .collect(),
        );
        let revision = self.latest_revision(workspace).await?;
        // A model whose joints cannot be read still has its saved movements.
        if let Ok((mechanism, _)) = self.motion_source(workspace, &revision).await
            && let Ok(evaluation) = mechanism.evaluate()
        {
            motions.extend(evaluation.joints.iter().filter_map(|joint| {
                // Only whether it moves matters here, not how far a slide goes.
                let request = joint_request(workspace, &revision, joint, 1.)?;
                Some(ListedMotion {
                    id: format!("{JOINT_PREFIX}{}", joint.id),
                    title: request.title,
                    source: "joint",
                })
            }));
        }
        Ok(MotionList {
            workspace_id: workspace.to_owned(),
            revision,
            motions,
        })
    }
    /// Take a saved movement off the menu, with any other of the same title
    /// that would take its place. The files stay, so links keep playing.
    pub async fn hide_motion(&self, workspace: &str, id: &str) -> Result<()> {
        if !valid_id(id) {
            return Err(invalid("Only saved movements can be removed"));
        }
        let saved = self.saved_motions(workspace).await?;
        let title = saved
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, saved)| title_key(&saved.request.title))
            .ok_or_else(|| Error::domain("NOT_FOUND", "This motion is no longer available"))?;
        for (id, mut saved) in saved {
            if !saved.hidden && title_key(&saved.request.title) == title {
                saved.hidden = true;
                self.save_motion(&id, &saved).await?;
            }
        }
        Ok(())
    }
    async fn saved_motions(&self, workspace: &str) -> Result<Vec<(String, SavedMotion)>> {
        let folder = self.root.join("motions");
        let workspace = workspace.to_owned();
        tokio::task::spawn_blocking(move || read_folder(&folder, &workspace))
            .await
            .map_err(|_| Error::domain("IO_ERROR", "The movements could not be listed"))?
    }
    async fn replay_joint(&self, workspace: &str, joint_id: &str) -> Result<Plan> {
        let _memory = self.pin_workspace(workspace).await?;
        let revision = self.latest_revision(workspace).await?;
        let (mechanism, model) = self.motion_source(workspace, &revision).await?;
        let evaluation = mechanism.evaluate()?;
        let slide_mm =
            FREE_SLIDE_SHARE * model_size(&model, &posed(&evaluation, &BTreeMap::new())).max(1.);
        let request = evaluation
            .joints
            .iter()
            .find(|joint| joint.id == joint_id)
            .and_then(|joint| joint_request(workspace, &revision, joint, slide_mm * 1e-3))
            .ok_or_else(|| Error::domain("NOT_FOUND", "This joint can no longer be moved"))?;
        let mut plan = self.plan_motion(&request).await?.0;
        plan.id = format!("{JOINT_PREFIX}{joint_id}");
        Ok(plan)
    }
    async fn latest_revision(&self, workspace: &str) -> Result<String> {
        let workspaces = self.workspace(workspace).await?;
        let ws = workspaces
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        Ok(ws.stored.current.clone())
    }
    async fn revision_model(&self, workspace: &str, revision: &str) -> Result<Value> {
        let workspaces = self.workspace(workspace).await?;
        let ws = workspaces
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
        Ok(if ws.stored.current == revision {
            ws.stored.current_revision().model.clone()
        } else {
            ws.stored.revisions.load(revision).await?.model.clone()
        })
    }
    /// Every face, or every edge, of a part that can be measured.
    async fn candidates(
        &self,
        workspace: &str,
        revision: &str,
        part: &Value,
        faces: bool,
    ) -> Result<Vec<Candidate>> {
        let shown = if faces {
            self.display_faces(workspace, revision, part).await?
        } else {
            self.display_edges(workspace, revision, part).await?
        };
        let mut labels = BTreeMap::<String, Vec<String>>::new();
        for (label, ids) in part["features"].as_object().into_iter().flatten() {
            for id in ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                labels.entry(id.to_owned()).or_default().push(label.clone());
            }
        }
        tokio::task::spawn_blocking(move || {
            shown
                .into_iter()
                .filter_map(|(id, points)| {
                    Some(Candidate {
                        geometry: geometry(&id, &points)?,
                        labels: labels.remove(&id).unwrap_or_default(),
                        id,
                    })
                })
                .collect()
        })
        .await
        .map_err(|_| invalid("The part's faces could not be measured"))
    }
    async fn anchors(&self, args: &ShowMotion, model: &Value) -> Result<Vec<Anchor>> {
        let mut read = BTreeMap::new();
        let mut anchors = Vec::new();
        for (from, uses) in references(args) {
            let faces = from.entity_id.starts_with("face:");
            let part = find_part(model, &from.instance_id).ok_or_else(changed_too_much)?;
            let cache = (from.instance_id.clone(), faces);
            if !read.contains_key(&cache) {
                let found = self
                    .candidates(&args.workspace_id, &args.revision, part, faces)
                    .await?;
                read.insert(cache.clone(), found);
            }
            anchors.push(anchor(&from, uses, &read[&cache]).ok_or_else(changed_too_much)?);
        }
        Ok(anchors)
    }
    /// The saved request, pointing at the same geometry in a newer revision.
    async fn moved_to(&self, saved: &SavedMotion, revision: String) -> Result<ShowMotion> {
        let mut request = saved.request.clone();
        let model = self
            .revision_model(&request.workspace_id, &revision)
            .await?;
        reconcile_parts(&mut request, &model)?;
        let mut read = BTreeMap::new();
        let mut found = Found::new();
        for (from, uses) in references(&request) {
            let anchor = saved
                .anchors
                .iter()
                .find(|anchor| anchor.reference == from)
                .ok_or_else(|| {
                    changed_too_much()
                        .with_details(json!({"reason":"missing_anchor","reference":from}))
                })?;
            let faces = from.entity_id.starts_with("face:");
            let part = find_part(&model, &from.instance_id).ok_or_else(|| {
                changed_too_much()
                    .with_details(json!({"reason":"missing_reference_part","reference":from}))
            })?;
            let cache = (from.instance_id.clone(), faces);
            if !read.contains_key(&cache) {
                let candidates = self
                    .candidates(&request.workspace_id, &revision, part, faces)
                    .await?;
                read.insert(cache.clone(), candidates);
            }
            let now =
                find_again(anchor, uses, &read[&cache], part_size(part)).ok_or_else(|| {
                    changed_too_much()
                        .with_details(json!({"reason":"unmatched_geometry","reference":from}))
                })?;
            let reversed = DVec3::from_array(anchor.geometry.direction)
                .dot(DVec3::from_array(now.geometry.direction))
                < 0.;
            found.insert(key(&from), (now.id.clone(), reversed));
        }
        retarget(&mut request, &found);
        request.revision = revision;
        Ok(request)
    }
    async fn save_motion(&self, id: &str, saved: &SavedMotion) -> Result<()> {
        let path = self.motion_path(id);
        let bytes = serde_json::to_vec(saved)?;
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(path.parent().unwrap())?;
            crate::native::project::atomic_write(&path, &bytes)
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "The motion could not be saved"))??;
        Ok(())
    }
    fn motion_path(&self, id: &str) -> std::path::PathBuf {
        self.root.join("motions").join(format!("{id}.json"))
    }
    async fn plan_motion(
        &self,
        args: &ShowMotion,
    ) -> Result<(Plan, Vec<StepReply>, Value, linkage::Poses)> {
        check(args)?;
        let (mechanism, model) = self
            .motion_source(&args.workspace_id, &args.revision)
            .await?;
        let rest = posed(&mechanism.evaluate()?, &BTreeMap::new());
        let mut surfaces = BTreeMap::new();
        let faces = args
            .connections
            .iter()
            .flat_map(|connection| match connection {
                Connection::RestsAgainst { face, other } => vec![face, other],
                Connection::Swivels { ball, .. } => vec![ball],
                _ => vec![],
            });
        for from in faces {
            if surfaces.contains_key(&key(from)) {
                continue;
            }
            let part = model["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|part| part["instance_id"] == from.instance_id.as_str())
                .ok_or_else(|| invalid(format!("The model has no part `{}`", from.instance_id)))?;
            let faces = self
                .display_faces(&args.workspace_id, &args.revision, part)
                .await?;
            let corners = faces
                .iter()
                .find(|(id, _)| *id == from.entity_id)
                .map(|(_, corners)| corners)
                .ok_or_else(|| {
                    Error::domain(
                        "STALE_ENTITY",
                        format!("`{}` has no face `{}`", from.instance_id, from.entity_id),
                    )
                })?;
            let mut surface = Surface::measure(corners).ok_or_else(|| {
                invalid(format!(
                    "`{}` of `{}` is not flat, round or part of a ball, so its contact cannot be followed",
                    from.entity_id, from.instance_id
                ))
            })?;
            let others: Vec<_> = faces
                .iter()
                .filter(|(id, _)| *id != from.entity_id)
                .filter_map(|(_, corners)| Surface::measure(corners))
                .collect();
            surface.join(others.iter());
            surfaces.insert(key(from), surface);
        }
        let mut axes = BTreeMap::new();
        let moves = args
            .steps
            .iter()
            .flat_map(|step| &step.moves)
            .filter_map(|movement| match movement {
                Move::Axis { axis, .. } => Some(axis),
                Move::Joint { .. } => None,
            });
        let joined = args
            .connections
            .iter()
            .filter_map(|connection| match connection {
                Connection::Turns { axis, .. }
                | Connection::Slides { axis, .. }
                | Connection::Screws { axis, .. } => Some(axis),
                _ => None,
            });
        for axis in moves.chain(joined) {
            let key = key(axis);
            if axes.contains_key(&key) {
                continue;
            }
            let points = self
                .display_points(
                    &args.workspace_id,
                    &args.revision,
                    &model,
                    &axis.instance_id,
                    &axis.entity_id,
                )
                .await?;
            let found = if axis.entity_id.starts_with("face:") {
                face_axis(&points)
            } else {
                edge_axis(&points)
            };
            let found = found.ok_or_else(|| {
                    invalid(format!(
                        "`{}` of `{}` has no single axis; choose a flat or round face, or a straight or circular edge",
                        axis.entity_id, axis.instance_id
                    ))
                })?;
            axes.insert(key, found);
        }
        let centers = model["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| {
                let bounds: crate::geometry::Bounds =
                    serde_json::from_value(part["bounds"].clone()).ok()?;
                let center = (DVec3::from_array(bounds.min) + DVec3::from_array(bounds.max)) * 0.5;
                Some((part["instance_id"].as_str()?.to_owned(), center))
            })
            .collect();
        let request = args.clone();
        let planned = tokio::task::spawn_blocking(move || {
            plan(
                &request,
                Scene {
                    mechanism,
                    centers,
                    axes,
                    surfaces,
                },
            )
        })
        .await
        .map_err(|_| invalid("The motion could not be calculated"))??;
        let id = crate::portable::bytes_hash(&serde_json::to_vec(args)?)[..16].to_owned();
        Ok((
            Plan {
                id,
                workspace_id: args.workspace_id.clone(),
                revision: args.revision.clone(),
                title: args.title.clone(),
                assumed: planned.assumed,
                duration_s: planned.steps.last().map_or(0., |step| step.end_s),
                steps: planned.steps,
                frames: planned.frames,
            },
            planned.replies,
            model,
            rest,
        ))
    }
}
fn connection(id: &str, other: &str, found: Suggestion) -> Connection {
    let pair = [id, other];
    let parts = pair.map(str::to_owned).to_vec();
    let from = |part: usize, entity_id: String| AxisFrom {
        instance_id: pair[part].to_owned(),
        entity_id,
    };
    match found {
        Suggestion::Fixed => Connection::Fixed { parts },
        Suggestion::Turns { part, face } => Connection::Turns {
            parts,
            axis: from(part, face),
        },
        Suggestion::Slides { part, face } => Connection::Slides {
            parts,
            axis: from(part, face),
        },
        Suggestion::Swivels { part, face } => Connection::Swivels {
            parts,
            ball: from(part, face),
        },
        Suggestion::Rests { faces: [a, b] } => Connection::RestsAgainst {
            face: from(0, a),
            other: from(1, b),
        },
    }
}
/// Finds touching parts, reading each part's geometry at most once.
struct Neighbors<'a> {
    core: &'a Core,
    workspace: &'a str,
    revision: &'a str,
    parts: BTreeMap<&'a str, &'a Value>,
    poses: linkage::Poses,
    bodies: BTreeMap<String, std::sync::Arc<Body>>,
}
impl<'a> Neighbors<'a> {
    fn new(
        core: &'a Core,
        workspace: &'a str,
        revision: &'a str,
        model: &'a Value,
        poses: linkage::Poses,
    ) -> Self {
        let parts = model["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| Some((part["instance_id"].as_str()?, part)))
            .filter(|(id, _)| poses.contains_key(*id))
            .collect();
        Self {
            core,
            workspace,
            revision,
            parts,
            poses,
            bodies: BTreeMap::new(),
        }
    }
    fn known(&self, id: &str) -> Result<()> {
        self.parts.contains_key(id).then_some(()).ok_or_else(|| {
            invalid(format!(
                "The model has no part `{id}`; use instance_id from get_project"
            ))
        })
    }
    /// The box around a part in the model frame.
    fn bounds(&self, id: &str) -> Option<[DVec3; 2]> {
        let bounds: crate::geometry::Bounds =
            serde_json::from_value(self.parts.get(id)?["bounds"].clone()).ok()?;
        let (min, max) = (DVec3::from_array(bounds.min), DVec3::from_array(bounds.max));
        let pose = self.poses[id];
        let (center, half) = ((min + max) / 2., (max - min) / 2.);
        let m = pose.matrix3;
        let reach = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
        let center = pose.transform_point3(center);
        Some([center - reach, center + reach])
    }
    async fn body(&mut self, id: &str) -> Result<std::sync::Arc<Body>> {
        if let Some(body) = self.bodies.get(id) {
            return Ok(body.clone());
        }
        let faces = self
            .core
            .display_faces(self.workspace, self.revision, self.parts[id])
            .await?;
        let pose = self.poses[id];
        let body = tokio::task::spawn_blocking(move || Body::new(pose, &faces))
            .await
            .map_err(|_| invalid("The part's faces could not be measured"))?;
        let body = std::sync::Arc::new(body);
        self.bodies.insert(id.to_owned(), body.clone());
        Ok(body)
    }
    /// The parts that touch `id`, except those in `skip`.
    async fn around(
        &mut self,
        id: &str,
        skip: &BTreeSet<String>,
    ) -> Result<Vec<(String, Vec<Suggestion>)>> {
        let Some([min, max]) = self.bounds(id) else {
            return Ok(vec![]);
        };
        let reach = DVec3::splat(linkage::TOUCHING_MM);
        let near: Vec<String> = self
            .parts
            .keys()
            .filter(|other| **other != id && !skip.contains(**other))
            .filter(|other| {
                self.bounds(other).is_some_and(|[low, high]| {
                    (low - reach).cmple(max).all() && (high + reach).cmpge(min).all()
                })
            })
            .map(|other| (*other).to_owned())
            .collect();
        let own = self.body(id).await?;
        let mut found = Vec::new();
        for other in near {
            let theirs = self.body(&other).await?;
            let own = own.clone();
            let suggestions = tokio::task::spawn_blocking(move || linkage::suggest(&own, &theirs))
                .await
                .map_err(|_| invalid("The touching faces could not be compared"))?;
            if !suggestions.is_empty() {
                found.push((other, suggestions));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
#[path = "../tests/unit/motion_preview.rs"]
mod tests;
