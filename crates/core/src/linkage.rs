//! How connected parts move each other.
//!
//! Every part that may move is a free rigid body. Connections are equations
//! between two parts, and a drive is one more equation, so moving one part
//! works out the rest. Nothing here knows about kinds of mechanisms: a hinge
//! chain, a cam or a wedge is only a set of connections. Each connection holds
//! what is true in the built pose, so clearances and drawn overlaps stay.
use crate::{
    Error, Result,
    motion_preview::{Axis, face_axis},
};
use glam::{DAffine3, DQuat, DVec3};
use nalgebra::{DMatrix, DVector, SymmetricEigen};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{PI, TAU},
};

/// Largest gap or overlap, in mm, between surfaces that count as touching.
pub(crate) const TOUCHING_MM: f64 = 0.5;
/// How far, in mm, a connection may be off in a pose that is shown.
const TOLERANCE_MM: f64 = 0.02;
/// Motions weaker than this, relative to the strongest, count as free.
const FREE: f64 = 1e-4;
const PARALLEL: f64 = 0.9998;
const MAX_BODIES: usize = 40;

pub(crate) type Poses = BTreeMap<String, DAffine3>;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_PARAMETER", message)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shape {
    Flat,
    Round { radius: f64, hollow: bool },
    Ball { radius: f64, hollow: bool },
}
/// A face whose contact can be calculated exactly, in its part's own frame.
#[derive(Clone, Debug)]
pub(crate) struct Surface {
    pub shape: Shape,
    /// On the face when flat, else the middle of its center line, or its center.
    pub point: DVec3,
    /// Outward normal when flat, else the center line.
    pub direction: DVec3,
    corners: Vec<DVec3>,
    u: DVec3,
    v: DVec3,
    /// Extent along `u` and `v`; when round, angles around the center line.
    min: [f64; 2],
    max: [f64; 2],
}
impl Surface {
    pub(crate) fn measure(corners: &[DVec3]) -> Option<Self> {
        let mut normal = DVec3::ZERO;
        let mut flat = true;
        let mut normals = Vec::with_capacity(corners.len() / 3);
        for t in corners.chunks_exact(3) {
            let cross = (t[1] - t[0]).cross(t[2] - t[0]);
            if cross.length() > 1e-12 {
                normal += cross;
                normals.push(((t[0] + t[1] + t[2]) / 3., cross));
            }
        }
        let mean = normal.normalize_or_zero();
        for (_, n) in &normals {
            flat &= n.normalize().dot(mean) >= PARALLEL;
        }
        if normals.is_empty() {
            return None;
        }
        // The normals of a hollow face point at its center.
        let hollow = |center: &dyn Fn(DVec3) -> DVec3| {
            normals
                .iter()
                .map(|(at, n)| (*at - center(*at)).dot(*n))
                .sum::<f64>()
                < 0.
        };
        let build = |shape, axis: Axis| {
            let mut surface = Self {
                shape,
                point: axis.point,
                direction: axis.direction,
                corners: corners.to_vec(),
                u: axis.direction.any_orthonormal_vector(),
                v: DVec3::ZERO,
                min: [0.; 2],
                max: [0.; 2],
            };
            surface.v = surface.direction.cross(surface.u);
            surface.extend();
            surface
        };
        if flat {
            return Some(build(Shape::Flat, face_axis(corners)?));
        }
        if let Some(axis) = face_axis(corners) {
            let nearest =
                |p: DVec3| axis.point + axis.direction * (p - axis.point).dot(axis.direction);
            let radius = mean_of(corners.iter().map(|p| p.distance(nearest(*p))));
            let even = |p: &DVec3| (p.distance(nearest(*p)) - radius).abs() <= 0.005 * radius;
            return (radius > 0.05 && corners.iter().all(even)).then(|| {
                let hollow = hollow(&nearest);
                build(Shape::Round { radius, hollow }, axis)
            });
        }
        let center = ball_center(corners)?;
        let radius = mean_of(corners.iter().map(|p| p.distance(center)));
        let even = |p: &DVec3| (p.distance(center) - radius).abs() <= 0.005 * radius;
        (radius > 0.05 && corners.iter().all(even)).then(|| {
            let hollow = hollow(&|_| center);
            let axis = Axis {
                point: center,
                direction: DVec3::Z,
            };
            build(Shape::Ball { radius, hollow }, axis)
        })
    }
    /// Recalculate the extents from the corners.
    fn extend(&mut self) {
        let local: Vec<DVec3> = self
            .corners
            .iter()
            .map(|p| {
                let d = *p - self.point;
                DVec3::new(d.dot(self.u), d.dot(self.v), d.dot(self.direction))
            })
            .collect();
        let range = |values: &mut dyn Iterator<Item = f64>| {
            values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
        };
        match self.shape {
            Shape::Flat => {
                let (a, b) = (
                    range(&mut local.iter().map(|p| p.x)),
                    range(&mut local.iter().map(|p| p.y)),
                );
                (self.min, self.max) = ([a.0, b.0], [a.1, b.1]);
            }
            Shape::Round { .. } => {
                let (low, high) = range(&mut local.iter().map(|p| p.z));
                self.point += self.direction * ((low + high) / 2.);
                let mut angles: Vec<f64> = local.iter().map(|p| p.y.atan2(p.x)).collect();
                angles.sort_by(f64::total_cmp);
                // The widest step between corners is where the face is open.
                let mut open = (angles[0] + TAU - angles[angles.len() - 1], angles[0]);
                for pair in angles.windows(2) {
                    if pair[1] - pair[0] > open.0 {
                        open = (pair[1] - pair[0], pair[1]);
                    }
                }
                let wide = if open.0 > PI / 3. { TAU - open.0 } else { TAU };
                let half = (high - low) / 2.;
                (self.min, self.max) = ([open.1, -half], [open.1 + wide, half]);
            }
            Shape::Ball { .. } => {}
        }
    }
    /// The same surface continued by another face, as split faces are.
    fn continues(&self, other: &Self) -> bool {
        let same = |a: f64, b: f64| (a - b).abs() <= 0.01 * a.max(b);
        let between = other.point - self.point;
        match (self.shape, other.shape) {
            (Shape::Flat, Shape::Flat) => {
                self.direction.dot(other.direction) >= PARALLEL
                    && between.dot(self.direction).abs() <= 0.01
            }
            (
                Shape::Round { radius, hollow },
                Shape::Round {
                    radius: r,
                    hollow: h,
                },
            ) => {
                hollow == h
                    && same(radius, r)
                    && self.direction.dot(other.direction).abs() >= PARALLEL
                    && between.cross(self.direction).length() <= 0.02
            }
            (
                Shape::Ball { radius, hollow },
                Shape::Ball {
                    radius: r,
                    hollow: h,
                },
            ) => hollow == h && same(radius, r) && between.length() <= 0.02,
            _ => false,
        }
    }
    pub(crate) fn join<'a>(&mut self, others: impl Iterator<Item = &'a Self>) {
        let before = self.corners.len();
        for other in others {
            if self.continues(other) {
                self.corners.extend_from_slice(&other.corners);
            }
        }
        if self.corners.len() > before {
            self.extend();
        }
    }
    fn at(&self, pose: &DAffine3) -> Placed<'_> {
        let turn = |v: DVec3| pose.transform_vector3(v);
        Placed {
            surface: self,
            point: pose.transform_point3(self.point),
            direction: turn(self.direction),
            u: turn(self.u),
            v: turn(self.v),
        }
    }
    fn wide(&self) -> f64 {
        self.max[0] - self.min[0]
    }
}
fn mean_of(values: impl ExactSizeIterator<Item = f64>) -> f64 {
    let count = values.len() as f64;
    values.sum::<f64>() / count
}
fn ball_center(corners: &[DVec3]) -> Option<DVec3> {
    let mean = corners.iter().sum::<DVec3>() / corners.len() as f64;
    let mut normal = nalgebra::Matrix4::<f64>::zeros();
    let mut right = nalgebra::Vector4::<f64>::zeros();
    for p in corners {
        let d = *p - mean;
        let row = nalgebra::Vector4::new(2. * d.x, 2. * d.y, 2. * d.z, 1.);
        normal += row * row.transpose();
        right += row * d.length_squared();
    }
    let fit = normal.lu().solve(&right)?;
    let center = DVec3::new(fit[0], fit[1], fit[2]);
    center.is_finite().then(|| mean + center)
}

/// A surface in the model frame.
struct Placed<'a> {
    surface: &'a Surface,
    point: DVec3,
    direction: DVec3,
    u: DVec3,
    v: DVec3,
}
impl Placed<'_> {
    /// Whether the face is there in this direction from its center line.
    fn faces(&self, direction: DVec3) -> bool {
        match self.surface.shape {
            Shape::Flat => self.direction.dot(direction) > 0.,
            Shape::Round { .. } => {
                let angle = direction.dot(self.v).atan2(direction.dot(self.u));
                let slack = 2_f64.to_radians();
                (angle - self.surface.min[0] + slack).rem_euclid(TAU)
                    <= self.surface.wide() + 2. * slack
            }
            Shape::Ball { .. } => {
                let local = DVec3::new(
                    direction.dot(self.u),
                    direction.dot(self.v),
                    direction.dot(self.direction),
                );
                self.surface.corners.iter().any(|p| {
                    let d = *p - self.surface.point;
                    let d = DVec3::new(
                        d.dot(self.surface.u),
                        d.dot(self.surface.v),
                        d.dot(self.surface.direction),
                    );
                    d.normalize_or_zero().dot(local) >= 0.94
                })
            }
        }
    }
    /// How much of a flat face the points span, across both of its directions.
    fn overlap(&self, points: &[DVec3]) -> [f64; 2] {
        [(self.u, 0), (self.v, 1)].map(|(axis, i)| {
            let along = points.iter().map(|p| (*p - self.point).dot(axis));
            let low = along.clone().fold(f64::INFINITY, f64::min);
            let high = along.fold(f64::NEG_INFINITY, f64::max);
            high.min(self.surface.max[i]) - low.max(self.surface.min[i])
        })
    }
    fn ends(&self) -> [DVec3; 2] {
        [self.surface.min[1], self.surface.max[1]].map(|h| self.point + self.direction * h)
    }
    fn corners(&self) -> [DVec3; 4] {
        let (min, max) = (self.surface.min, self.surface.max);
        [
            [min[0], min[1]],
            [max[0], min[1]],
            [min[0], max[1]],
            [max[0], max[1]],
        ]
        .map(|[a, b]| self.point + self.u * a + self.v * b)
    }
}
/// How two surfaces meet: the gap between them, and whether the faces really
/// reach the place where they would touch.
struct Meeting {
    gap: f64,
    reached: bool,
    /// The size of the contact, to tell a main contact from a small one.
    size: f64,
}
/// `None` for surfaces that have no single place of contact.
fn meeting(a: &Placed, b: &Placed) -> Option<Meeting> {
    use Shape::*;
    let size = |shape| match shape {
        Flat => 0.,
        Round { radius, hollow } | Ball { radius, hollow } => {
            if hollow {
                -radius
            } else {
                radius
            }
        }
    };
    match (a.surface.shape, b.surface.shape) {
        (Flat, Flat) => {
            if a.direction.dot(b.direction) > -PARALLEL {
                return None;
            }
            let [wide, long] = b.overlap(&a.corners());
            Some(Meeting {
                gap: (a.point - b.point).dot(b.direction),
                reached: wide > -0.05 && long > -0.05,
                size: wide.max(0.) * long.max(0.),
            })
        }
        (Flat, _) => meeting(b, a),
        (Round { radius, hollow }, Flat) => {
            if hollow || a.direction.dot(b.direction).abs() > 0.02 {
                return None;
            }
            let line = a.ends().map(|end| end - b.direction * radius);
            let [wide, long] = b.overlap(&line);
            Some(Meeting {
                gap: (a.point - b.point).dot(b.direction) - radius,
                reached: a.faces(-b.direction) && wide > -0.05 && long > -0.05,
                size: wide.max(long),
            })
        }
        (Ball { radius, hollow }, Flat) => {
            if hollow {
                return None;
            }
            let [wide, long] = b.overlap(&[a.point]);
            Some(Meeting {
                gap: (a.point - b.point).dot(b.direction) - radius,
                reached: a.faces(-b.direction) && wide > -0.05 && long > -0.05,
                size: 0.,
            })
        }
        (sa, sb) => {
            let round = |s| matches!(s, Round { .. });
            let both = round(sa) && round(sb);
            if both && a.direction.dot(b.direction).abs() < PARALLEL {
                return None;
            }
            if size(sa) < 0. && size(sb) < 0. {
                return None;
            }
            let mut between = b.point - a.point;
            for side in [a, b] {
                if round(side.surface.shape) {
                    between -= side.direction * between.dot(side.direction);
                }
            }
            let apart = between.length();
            let toward = between.normalize_or_zero();
            let (ra, rb) = (size(sa), size(sb));
            // Side by side, or one inside the other's hollow.
            let (gap, from_a, from_b) = if ra > 0. && rb > 0. {
                (apart - ra - rb, toward, -toward)
            } else if ra < 0. {
                (-ra - rb - apart, toward, toward)
            } else {
                (-rb - ra - apart, -toward, -toward)
            };
            if toward == DVec3::ZERO || (ra + rb).abs() < 1e-9 {
                return None;
            }
            let along = if both {
                let mut h = a.ends().map(|end| (end - b.point).dot(b.direction));
                h.sort_by(f64::total_cmp);
                h[1].min(b.surface.max[1]) - h[0].max(b.surface.min[1])
            } else {
                0.
            };
            Some(Meeting {
                gap,
                reached: a.faces(from_a) && b.faces(from_b) && along > -0.05,
                size: along.max(0.),
            })
        }
    }
}

/// How two parts are joined, with geometry already looked up.
pub(crate) enum Link {
    Turns(Axis),
    Slides(Axis),
    Screws(Axis, f64),
    Swivels(DVec3),
    Rests(Box<[Surface; 2]>),
}
struct Rule {
    parts: [String; 2],
    kind: Kind,
}
enum Kind {
    /// The same frame seen from both parts, its Z along the axis.
    Frames { frames: [DAffine3; 2], keep: Keep },
    Rests {
        surfaces: Box<[Surface; 2]>,
        rest: Vec<f64>,
    },
}
#[derive(Clone, Copy)]
enum Keep {
    Turns,
    Slides,
    Screws { lead_mm: f64 },
    Swivels,
}
/// Rotation of a quaternion about Z, within half a turn either way.
fn twist(q: DQuat, axis: DVec3) -> f64 {
    let angle = 2. * q.xyz().dot(axis).atan2(q.w);
    (angle + PI).rem_euclid(TAU) - PI
}
/// Twice the vector part: the rotation vector of small rotations.
fn small(q: DQuat) -> DVec3 {
    let q = if q.w < 0. { -q } else { q };
    q.xyz() * 2.
}
fn rotation(transform: &DAffine3) -> DQuat {
    DQuat::from_mat3(&transform.matrix3).normalize()
}
/// What a contact between surfaces keeps, in mm; `size` turns angles into mm.
fn contact(a: &Placed, b: &Placed, size: f64) -> Vec<f64> {
    let round = |s: &Placed| matches!(s.surface.shape, Shape::Round { .. });
    let between = a.point - b.point;
    match (a.surface.shape, b.surface.shape) {
        (Shape::Flat, Shape::Flat) => vec![
            between.dot(b.direction),
            a.direction.dot(b.u) * size,
            a.direction.dot(b.v) * size,
        ],
        (Shape::Flat, _) => contact(b, a, size),
        (_, Shape::Flat) => {
            let mut values = vec![between.dot(b.direction)];
            if round(a) {
                values.push(a.direction.dot(b.direction) * size);
            }
            values
        }
        _ => {
            let mut across = between;
            for side in [a, b] {
                if round(side) {
                    across -= side.direction * across.dot(side.direction);
                }
            }
            let mut values = vec![across.length()];
            if round(a) && round(b) {
                values.push(a.direction.dot(b.u) * size);
                values.push(a.direction.dot(b.v) * size);
            }
            values
        }
    }
}
impl Rule {
    /// How far the connection is off, in mm; `turned` is a screw's last angle.
    fn miss(&self, a: &DAffine3, b: &DAffine3, turned: f64, size: f64) -> Vec<f64> {
        match &self.kind {
            Kind::Frames { frames, keep } => {
                let relative = (*a * frames[0]).inverse() * (*b * frames[1]);
                let t = relative.translation;
                let q = rotation(&relative);
                let w = small(q) * size;
                match keep {
                    Keep::Turns => vec![t.x, t.y, t.z, w.x, w.y],
                    Keep::Slides => vec![t.x, t.y, w.x, w.y, w.z],
                    Keep::Screws { lead_mm } => {
                        let angle = unwrapped(twist(q, DVec3::Z), turned);
                        vec![t.x, t.y, w.x, w.y, t.z - lead_mm * angle / TAU]
                    }
                    Keep::Swivels => vec![t.x, t.y, t.z],
                }
            }
            Kind::Rests { surfaces, rest } => {
                contact(&surfaces[0].at(a), &surfaces[1].at(b), size)
                    .iter()
                    .zip(rest)
                    .enumerate()
                    // Tilts were kept as slopes, which do not depend on size.
                    .map(|(i, (now, rest))| now - rest * if i == 0 { 1. } else { size })
                    .collect()
            }
        }
    }
    fn angle(&self, a: &DAffine3, b: &DAffine3, turned: f64) -> f64 {
        match &self.kind {
            Kind::Frames {
                frames,
                keep: Keep::Screws { .. },
            } => {
                let relative = (*a * frames[0]).inverse() * (*b * frames[1]);
                unwrapped(twist(rotation(&relative), DVec3::Z), turned)
            }
            _ => 0.,
        }
    }
    fn describe(&self) -> String {
        format!("`{}` and `{}`", self.parts[0], self.parts[1])
    }
}
fn unwrapped(angle: f64, near: f64) -> f64 {
    angle + ((near - angle) / TAU).round() * TAU
}

/// One part's requested movement about a line in the model frame.
pub(crate) struct Drive {
    pub parts: Vec<String>,
    pub axis: Axis,
    pub turn_rad: f64,
    pub slide_mm: f64,
}
impl Drive {
    fn pose(&self, fraction: f64) -> DAffine3 {
        DAffine3::from_translation(
            self.axis.point + self.axis.direction * (self.slide_mm * fraction),
        ) * DAffine3::from_quat(DQuat::from_axis_angle(
            self.axis.direction,
            self.turn_rad * fraction,
        )) * DAffine3::from_translation(-self.axis.point)
    }
}
/// Where a movement ended before its target.
#[derive(Debug)]
pub(crate) struct Stop {
    pub fraction: f64,
    pub reason: String,
}

/// The connections of a model, in the pose they were made in.
pub(crate) struct Linkage {
    rules: Vec<Rule>,
    turned: Vec<f64>,
    fixed: Vec<Vec<String>>,
    still: BTreeSet<String>,
}
impl Linkage {
    pub(crate) fn new(
        links: Vec<([String; 2], Link)>,
        fixed: Vec<Vec<String>>,
        still: BTreeSet<String>,
        rest: &Poses,
    ) -> Result<Self> {
        let known = |part: &String| {
            rest.contains_key(part).then_some(()).ok_or_else(|| {
                invalid(format!(
                    "The model has no part `{part}`; use instance_id from get_project"
                ))
            })
        };
        fixed.iter().flatten().chain(&still).try_for_each(known)?;
        let mut rules = Vec::with_capacity(links.len());
        for (parts, link) in links {
            parts.iter().try_for_each(known)?;
            if parts[0] == parts[1] {
                return Err(invalid(format!(
                    "`{}` cannot be connected to itself; name the two parts that meet",
                    parts[0]
                )));
            }
            let poses = [rest[&parts[0]], rest[&parts[1]]];
            let framed = |axis: Axis, keep| {
                let frame = DAffine3::from_rotation_translation(
                    DQuat::from_rotation_arc(DVec3::Z, axis.direction),
                    axis.point,
                );
                Kind::Frames {
                    frames: poses.map(|pose| pose.inverse() * frame),
                    keep,
                }
            };
            let kind = match link {
                Link::Turns(axis) => framed(axis, Keep::Turns),
                Link::Slides(axis) => framed(axis, Keep::Slides),
                Link::Screws(axis, lead_mm) => framed(axis, Keep::Screws { lead_mm }),
                Link::Swivels(point) => framed(
                    Axis {
                        point,
                        direction: DVec3::Z,
                    },
                    Keep::Swivels,
                ),
                Link::Rests(surfaces) => {
                    let (a, b) = (surfaces[0].at(&poses[0]), surfaces[1].at(&poses[1]));
                    let names = format!("`{}` and `{}`", parts[0], parts[1]);
                    let met = meeting(&a, &b).ok_or_else(|| {
                        invalid(format!(
                            "The chosen faces of {names} cannot rest against each other: use flat faces that face each other, a round face that lies along a flat face, or round faces side by side"
                        ))
                    })?;
                    if met.gap.abs() > 2. * TOUCHING_MM {
                        return Err(invalid(format!(
                            "The chosen faces of {names} are {:.2} mm {}; faces that rest against each other must touch at the start",
                            met.gap.abs(),
                            if met.gap > 0. {
                                "apart"
                            } else {
                                "inside each other"
                            }
                        )));
                    }
                    if !met.reached {
                        return Err(invalid(format!(
                            "The chosen faces of {names} do not meet: extended far enough they would touch, but not where the faces are"
                        )));
                    }
                    let rest = contact(&a, &b, 1.);
                    Kind::Rests { surfaces, rest }
                }
            };
            rules.push(Rule { parts, kind });
        }
        Ok(Self {
            turned: vec![0.; rules.len()],
            rules,
            fixed,
            still,
        })
    }
    /// Move the driven parts and everything connected to them. `show` gets each
    /// solved pose; a movement that the connections block ends early.
    pub(crate) fn run(
        &mut self,
        start: &Poses,
        centers: &BTreeMap<String, DVec3>,
        drives: &[Drive],
        samples: usize,
        mut show: impl FnMut(f64, &Poses),
    ) -> Result<Option<Stop>> {
        let solver = Solver::new(self, start, centers, drives)?;
        let mut state = State {
            bodies: vec![DAffine3::IDENTITY; solver.centers.len()],
            turned: self.turned.clone(),
            driven: vec![0.; drives.len()],
        };
        let mut at = 0.;
        let mut loose: Option<BTreeSet<usize>> = None;
        let mut stop = None;
        'samples: for sample in 1..=samples {
            let target = sample as f64 / samples as f64;
            let mut stride = target - at;
            let least = stride / 64.;
            while at < target - 1e-12 {
                let next = (at + stride).min(target);
                match solver.solve(&state, next) {
                    Ok((solved, free)) => {
                        state = solved;
                        at = next;
                        // A part is loose if it is so in every pose, not only
                        // where a mechanism passes a dead point.
                        loose = Some(match loose {
                            Some(before) => &before & &free,
                            None => free,
                        });
                    }
                    Err(reason) => {
                        stride /= 2.;
                        if stride < least {
                            stop = Some(Stop {
                                fraction: at,
                                reason,
                            });
                            if at > 0. {
                                show(at, &solver.poses(&state));
                            }
                            break 'samples;
                        }
                    }
                }
            }
            show(at, &solver.poses(&state));
        }
        // Within the tolerance even a held part gives a little.
        let slight = |drive: &Drive| {
            (drive.turn_rad * at).abs() < 0.5_f64.to_radians() && (drive.slide_mm * at).abs() < 0.05
        };
        if stop.is_some() && drives.iter().all(slight) {
            let reason = stop.map(|stop| stop.reason).unwrap_or_default();
            return Err(invalid(format!(
                "These connections do not let the part move at all: {reason}. Check which parts are listed as still and whether each connection is of the right type"
            )));
        }
        let loose: Vec<_> = loose
            .into_iter()
            .flatten()
            .map(|body| format!("`{}`", solver.names[body]))
            .collect();
        if !loose.is_empty() {
            return Err(invalid(format!(
                "The connections do not say how {} moves. Connect each of these to what guides it, or list it in `still` if it stays in place",
                loose.join(", ")
            )));
        }
        self.turned = state.turned;
        Ok(stop)
    }
}

#[derive(Clone)]
struct State {
    bodies: Vec<DAffine3>,
    turned: Vec<f64>,
    driven: Vec<f64>,
}
struct Solver<'a> {
    linkage: &'a Linkage,
    start: &'a Poses,
    drives: &'a [Drive],
    /// The moving body of each part that takes part; `None` stays still.
    body: BTreeMap<&'a str, Option<usize>>,
    /// Drives that only set one amount, because connections guide the part.
    guided: Vec<bool>,
    centers: Vec<DVec3>,
    names: Vec<&'a str>,
    rules: Vec<usize>,
    size: f64,
}
impl<'a> Solver<'a> {
    fn new(
        linkage: &'a Linkage,
        start: &'a Poses,
        centers: &BTreeMap<String, DVec3>,
        drives: &'a [Drive],
    ) -> Result<Self> {
        // Parts that move as one share a leader.
        let mut leader = BTreeMap::<&str, &str>::new();
        fn find<'a>(leader: &BTreeMap<&'a str, &'a str>, mut part: &'a str) -> &'a str {
            while let Some(&next) = leader.get(part)
                && next != part
            {
                part = next;
            }
            part
        }
        let groups = linkage
            .fixed
            .iter()
            .chain(drives.iter().map(|drive| &drive.parts));
        for part in linkage
            .rules
            .iter()
            .flat_map(|rule| &rule.parts)
            .chain(&linkage.still)
            .chain(groups.clone().flatten())
        {
            leader.insert(part, part);
        }
        for group in groups {
            for pair in group.windows(2) {
                let (a, b) = (find(&leader, &pair[0]), find(&leader, &pair[1]));
                leader.insert(b, a);
            }
        }
        let still: BTreeSet<&str> = linkage
            .still
            .iter()
            .map(|part| find(&leader, part))
            .collect();
        let mut body = BTreeMap::new();
        let mut members = Vec::<Vec<&str>>::new();
        let mut index = BTreeMap::new();
        for &part in leader.keys() {
            let lead = find(&leader, part);
            if still.contains(lead) {
                body.insert(part, None);
                continue;
            }
            let at = *index.entry(lead).or_insert_with(|| {
                members.push(vec![]);
                members.len() - 1
            });
            members[at].push(part);
            body.insert(part, Some(at));
        }
        if members.len() > MAX_BODIES {
            return Err(invalid(format!(
                "Connect at most {MAX_BODIES} separately moving parts"
            )));
        }
        for drive in drives {
            if let Some(part) = drive
                .parts
                .iter()
                .find(|part| body[part.as_str()].is_none())
            {
                return Err(invalid(format!(
                    "`{part}` is asked to move, but is listed as still or fixed to a part that is"
                )));
            }
        }
        let mut rules = Vec::new();
        for (i, rule) in linkage.rules.iter().enumerate() {
            let [a, b] = rule.parts.each_ref().map(|part| body[part.as_str()]);
            if a != b {
                rules.push(i);
            } else if a.is_some() {
                return Err(invalid(format!(
                    "{} are connected, but also carried as one piece. In `parts` of a move list only the part you push; its connections move the others",
                    rule.describe()
                )));
            }
        }
        let guided = drives
            .iter()
            .map(|drive| {
                let own = body[drive.parts[0].as_str()];
                rules.iter().any(|&i| {
                    let rule = &linkage.rules[i];
                    matches!(&rule.kind, Kind::Frames { .. })
                        && rule.parts.iter().any(|part| body[part.as_str()] == own)
                })
            })
            .collect();
        let world = |part: &str| {
            start[part].transform_point3(centers.get(part).copied().unwrap_or_default())
        };
        let middles: Vec<DVec3> = members
            .iter()
            .map(|parts| parts.iter().map(|part| world(part)).sum::<DVec3>() / parts.len() as f64)
            .collect();
        // A typical length, so that angles and distances weigh alike.
        let mean = middles.iter().sum::<DVec3>() / middles.len().max(1) as f64;
        let mut size = middles
            .iter()
            .map(|p| p.distance(mean))
            .fold(10_f64, f64::max);
        for &i in &rules {
            if let Kind::Frames { frames, .. } = &linkage.rules[i].kind {
                let at = start[&linkage.rules[i].parts[0]].transform_point3(frames[0].translation);
                size = size.max(at.distance(mean));
            }
        }
        Ok(Self {
            linkage,
            start,
            drives,
            body,
            guided,
            centers: middles,
            names: members.iter().map(|parts| parts[0]).collect(),
            rules,
            size,
        })
    }
    fn poses(&self, state: &State) -> Poses {
        self.body
            .iter()
            .filter_map(|(part, body)| {
                Some((
                    (*part).to_owned(),
                    state.bodies[(*body)?] * self.start[*part],
                ))
            })
            .collect()
    }
    fn part(&self, bodies: &[DAffine3], part: &str) -> DAffine3 {
        match self.body[part] {
            Some(body) => bodies[body] * self.start[part],
            None => self.start[part],
        }
    }
    fn rule(&self, i: usize, bodies: &[DAffine3], state: &State) -> Vec<f64> {
        let rule = &self.linkage.rules[i];
        let [a, b] = rule.parts.each_ref().map(|part| self.part(bodies, part));
        rule.miss(&a, &b, state.turned[i], self.size)
    }
    fn driven(&self, i: usize, bodies: &[DAffine3], from: &State) -> f64 {
        let own = self.body[self.drives[i].parts[0].as_str()].unwrap();
        let q = rotation(&bodies[own]) * rotation(&from.bodies[own]).inverse();
        from.driven[i] + twist(q, self.drives[i].axis.direction)
    }
    fn drive(&self, i: usize, bodies: &[DAffine3], from: &State, fraction: f64) -> Vec<f64> {
        let drive = &self.drives[i];
        let own = self.body[drive.parts[0].as_str()].unwrap();
        if !self.guided[i] {
            let off = drive.pose(fraction).inverse() * bodies[own];
            let point = drive.axis.point;
            let t = off.transform_point3(point) - point;
            let w = small(rotation(&off)) * self.size;
            return vec![t.x, t.y, t.z, w.x, w.y, w.z];
        }
        let mut values = Vec::new();
        if drive.turn_rad != 0. {
            values.push((self.driven(i, bodies, from) - drive.turn_rad * fraction) * self.size);
        }
        if drive.slide_mm != 0. {
            let point = drive.axis.point;
            let moved = bodies[own].transform_point3(point) - point;
            values.push(moved.dot(drive.axis.direction) - drive.slide_mm * fraction);
        }
        values
    }
    /// Move a body by one of its six coordinates; angles count as mm at `size`.
    fn nudge(&self, bodies: &mut [DAffine3], body: usize, by: [f64; 6]) {
        let center = bodies[body].transform_point3(self.centers[body]);
        let turn = DVec3::new(by[3], by[4], by[5]) / self.size;
        bodies[body] = DAffine3::from_translation(center + DVec3::new(by[0], by[1], by[2]))
            * DAffine3::from_quat(DQuat::from_scaled_axis(turn))
            * DAffine3::from_translation(-center)
            * bodies[body];
    }
    /// All equations at a pose, and their derivatives.
    fn equations(
        &self,
        state: &State,
        bodies: &[DAffine3],
        fraction: f64,
    ) -> (DVector<f64>, DMatrix<f64>) {
        type Equation<'b> = (Vec<usize>, Box<dyn Fn(&[DAffine3]) -> Vec<f64> + 'b>);
        let mut equations: Vec<Equation> = Vec::new();
        for &i in &self.rules {
            let touched = self.linkage.rules[i]
                .parts
                .iter()
                .filter_map(|part| self.body[part.as_str()])
                .collect();
            equations.push((touched, Box::new(move |b| self.rule(i, b, state))));
        }
        for i in 0..self.drives.len() {
            let own = self.body[self.drives[i].parts[0].as_str()].unwrap();
            equations.push((
                vec![own],
                Box::new(move |b| self.drive(i, b, state, fraction)),
            ));
        }
        const H: f64 = 1e-4;
        let columns = self.centers.len() * 6;
        let mut values = Vec::new();
        let mut rows = Vec::<Vec<f64>>::new();
        for (touched, equation) in &equations {
            let now = equation(bodies);
            let first = rows.len();
            rows.resize(first + now.len(), vec![0.; columns]);
            for &body in touched {
                for axis in 0..6 {
                    let side = |h: f64| {
                        let mut moved = bodies.to_vec();
                        let mut by = [0.; 6];
                        by[axis] = h;
                        self.nudge(&mut moved, body, by);
                        equation(&moved)
                    };
                    for (row, (up, down)) in side(H).iter().zip(side(-H)).enumerate() {
                        rows[first + row][body * 6 + axis] = (up - down) / (2. * H);
                    }
                }
            }
            values.extend(now);
        }
        (
            DVector::from_vec(values),
            DMatrix::from_fn(rows.len(), columns, |r, c| rows[r][c]),
        )
    }
    /// The pose at `fraction` nearest to the last one, and the bodies that the
    /// connections leave free there. The error says what blocks it.
    fn solve(
        &self,
        from: &State,
        fraction: f64,
    ) -> std::result::Result<(State, BTreeSet<usize>), String> {
        let mut bodies = from.bodies.clone();
        let split = |jacobian: &DMatrix<f64>| {
            let eigen = SymmetricEigen::new(jacobian.transpose() * jacobian);
            let floor = eigen.eigenvalues.max() * FREE * FREE;
            (eigen, floor)
        };
        for _ in 0..25 {
            let (miss, jacobian) = self.equations(from, &bodies, fraction);
            if miss.amax() < 1e-8 {
                break;
            }
            let (eigen, floor) = split(&jacobian);
            // The smallest change that fits: what nothing asks to move stays.
            let mut along = eigen.eigenvectors.transpose() * (jacobian.transpose() * &miss);
            for (value, strength) in along.iter_mut().zip(eigen.eigenvalues.iter()) {
                *value = if *strength > floor {
                    -*value / strength
                } else {
                    0.
                };
            }
            let mut change = &eigen.eigenvectors * along;
            let largest = change.amax();
            if largest > self.size {
                change *= self.size / largest;
            }
            for body in 0..bodies.len() {
                let by = std::array::from_fn(|axis| change[body * 6 + axis]);
                self.nudge(&mut bodies, body, by);
            }
            if largest < 1e-9 {
                break;
            }
        }
        let worst = |values: &[f64]| values.iter().fold(0_f64, |most, v| most.max(v.abs()));
        let blocking = self
            .rules
            .iter()
            .map(|&i| {
                (
                    worst(&self.rule(i, &bodies, from)),
                    self.linkage.rules[i].describe(),
                )
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let asked = (0..self.drives.len())
            .map(|i| worst(&self.drive(i, &bodies, from, fraction)))
            .fold(0_f64, f64::max);
        let missed = blocking.as_ref().map_or(0., |(miss, _)| *miss).max(asked);
        if missed.is_nan() || missed > TOLERANCE_MM {
            return Err(match blocking {
                Some((_, names)) => format!("the connection between {names} blocks it"),
                None => "the moves contradict each other".into(),
            });
        }
        for (body, (now, before)) in bodies.iter().zip(&from.bodies).enumerate() {
            let turned = rotation(now).angle_between(rotation(before));
            let center = self.centers[body];
            let moved = now
                .transform_point3(center)
                .distance(before.transform_point3(center));
            if turned > PI / 6. || moved > self.size {
                return Err(format!(
                    "`{}` would jump to another position",
                    self.names[body]
                ));
            }
        }
        for &i in &self.rules {
            let rule = &self.linkage.rules[i];
            if let Kind::Rests { surfaces, .. } = &rule.kind {
                let [a, b] = rule.parts.each_ref().map(|part| self.part(&bodies, part));
                if !meeting(&surfaces[0].at(&a), &surfaces[1].at(&b)).is_some_and(|m| m.reached) {
                    return Err(format!(
                        "{} run past the end of the faces they rest on",
                        rule.describe()
                    ));
                }
            }
        }
        let (_, jacobian) = self.equations(from, &bodies, fraction);
        let (eigen, floor) = split(&jacobian);
        let mut free = BTreeSet::new();
        for body in 0..bodies.len() {
            let share = |rows: std::ops::Range<usize>| -> f64 {
                eigen
                    .eigenvalues
                    .iter()
                    .enumerate()
                    .filter(|(_, strength)| **strength <= floor)
                    .flat_map(|(column, _)| {
                        let eigen = &eigen;
                        rows.clone()
                            .map(move |row| eigen.eigenvectors[(body * 6 + row, column)])
                    })
                    .map(|v| v * v)
                    .sum()
            };
            // A pin that can spin about its own middle is not worth asking about.
            if share(0..3) > 0.04 * share(3..6) + 1e-6 {
                free.insert(body);
            }
        }
        let mut state = State {
            driven: (0..self.drives.len())
                .map(|i| self.driven(i, &bodies, from))
                .collect(),
            turned: from.turned.clone(),
            bodies,
        };
        for &i in &self.rules {
            let rule = &self.linkage.rules[i];
            let [a, b] = rule
                .parts
                .each_ref()
                .map(|part| self.part(&state.bodies, part));
            state.turned[i] = rule.angle(&a, &b, from.turned[i]);
        }
        Ok((state, free))
    }
}

/// A part's measurable faces, with split ones joined.
pub(crate) struct Body {
    pub pose: DAffine3,
    pub surfaces: Vec<(String, Surface)>,
}
impl Body {
    pub(crate) fn new(pose: DAffine3, faces: &[(String, Vec<DVec3>)]) -> Self {
        let mut surfaces: Vec<(String, Surface)> = Vec::new();
        for (id, corners) in faces {
            let Some(surface) = Surface::measure(corners) else {
                continue;
            };
            match surfaces
                .iter_mut()
                .find(|(_, known)| known.continues(&surface))
            {
                Some((_, known)) => known.join(std::iter::once(&surface)),
                None => surfaces.push((id.clone(), surface)),
            }
        }
        Self { pose, surfaces }
    }
}
/// What the touching faces of two parts suggest. Faces are named by part, 0 or 1.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Suggestion {
    Fixed,
    Turns { part: usize, face: String },
    Slides { part: usize, face: String },
    Swivels { part: usize, face: String },
    Rests { faces: [String; 2] },
}
/// How the faces that touch now let two parts move against each other, the
/// likeliest first. A pair can get alternatives, of which at most one is right,
/// or several faces that rest on each other.
pub(crate) fn suggest(a: &Body, b: &Body) -> Vec<Suggestion> {
    let mut held = DMatrix::<f64>::zeros(6, 6);
    let origin = b.pose.translation;
    let mut hold = |push: DVec3, turn: DVec3| {
        let row = DVector::from_vec(vec![push.x, push.y, push.z, turn.x, turn.y, turn.z]);
        held += &row * row.transpose();
    };
    const SIZE: f64 = 10.;
    let mut pins = Vec::new();
    let mut balls = Vec::new();
    let mut rests = Vec::new();
    let mut walls = Vec::new();
    let placed: Vec<_> = b
        .surfaces
        .iter()
        .map(|(id, s)| (id, s.at(&b.pose)))
        .collect();
    for (id_a, surface) in &a.surfaces {
        let pa = surface.at(&a.pose);
        for (id_b, pb) in &placed {
            let between = pb.point - pa.point;
            match (pa.surface.shape, pb.surface.shape) {
                (
                    Shape::Round { radius: ra, hollow },
                    Shape::Round {
                        radius: rb,
                        hollow: h,
                    },
                ) if hollow != h
                    && pa.direction.dot(pb.direction).abs() >= PARALLEL
                    && between.cross(pa.direction).length() <= TOUCHING_MM =>
                {
                    let room = if hollow { ra - rb } else { rb - ra };
                    let mut span = pa.ends().map(|end| (end - pb.point).dot(pb.direction));
                    span.sort_by(f64::total_cmp);
                    let along = span[1].min(pb.surface.max[1]) - span[0].max(pb.surface.min[1]);
                    if (-0.1..=1.2 * TOUCHING_MM).contains(&room)
                        && along > 0.5
                        && pa.surface.wide().min(pb.surface.wide()) > PI
                    {
                        for side in [pa.u, pa.v] {
                            hold(side, (pa.point - origin).cross(side) / SIZE);
                            hold(DVec3::ZERO, side);
                        }
                        pins.push((along * ra, id_a.clone(), pa.direction));
                    }
                    continue;
                }
                (
                    Shape::Ball { radius: ra, hollow },
                    Shape::Ball {
                        radius: rb,
                        hollow: h,
                    },
                ) if hollow != h && between.length() <= TOUCHING_MM => {
                    if (ra - rb).abs() <= 1.2 * TOUCHING_MM {
                        balls.push(id_a.clone());
                    }
                    continue;
                }
                _ => {}
            }
            let Some(met) = meeting(&pa, pb) else {
                continue;
            };
            if met.gap.abs() > TOUCHING_MM || !met.reached {
                continue;
            }
            let flat = pa.surface.shape == Shape::Flat && pb.surface.shape == Shape::Flat;
            if flat {
                if met.size < 1. {
                    continue;
                }
                hold(pb.direction, (pa.point - origin).cross(pb.direction) / SIZE);
                hold(DVec3::ZERO, pb.u);
                hold(DVec3::ZERO, pb.v);
                walls.push((pb.direction, id_a.clone()));
            }
            // Line and point contacts are what drives a mechanism.
            let weight = if flat { met.size / 1e6 } else { 1. + met.size };
            rests.push((weight, [id_a.clone(), (*id_b).clone()]));
        }
    }
    if let Some(face) = balls.into_iter().next() {
        return vec![Suggestion::Swivels { part: 0, face }];
    }
    let eigen = SymmetricEigen::new(held);
    let free: Vec<_> = (0..6)
        .filter(|&i| eigen.eigenvalues[i] < 1e-4)
        .map(|i| eigen.eigenvectors.column(i).into_owned())
        .collect();
    if free.is_empty() {
        // Faces only push: parts that meet in this pose, such as closed jaws,
        // can still part if there is just one way out.
        let mut ways = Vec::<&(DVec3, String)>::new();
        for wall in &walls {
            let open = walls.iter().all(|(other, _)| other.dot(wall.0) > -1e-3)
                && pins
                    .iter()
                    .all(|(_, _, pin)| pin.dot(wall.0).abs() >= PARALLEL);
            if open && ways.iter().all(|way| way.0.dot(wall.0) < PARALLEL) {
                ways.push(wall);
            }
        }
        let mut found = vec![Suggestion::Fixed];
        if let [(_, face)] = ways.as_slice() {
            found.push(Suggestion::Slides {
                part: 0,
                face: face.clone(),
            });
        }
        return found;
    }
    // How much of the free movement turns about, or runs along, a direction.
    let share = |at: usize, direction: DVec3| -> f64 {
        free.iter()
            .map(|v| {
                DVec3::new(v[at], v[at + 1], v[at + 2])
                    .dot(direction)
                    .powi(2)
            })
            .sum()
    };
    pins.sort_by(|a, b| b.0.total_cmp(&a.0));
    if let Some((_, face, direction)) = pins.into_iter().next() {
        let face = face.to_string();
        let mut found = Vec::new();
        if share(3, direction) > 1e-3 {
            found.push(Suggestion::Turns {
                part: 0,
                face: face.clone(),
            });
        }
        if share(0, direction) > 1e-3 {
            found.push(Suggestion::Slides { part: 0, face });
        }
        return found;
    }
    if let [only] = free.as_slice() {
        let along = DVec3::new(only[0], only[1], only[2]);
        if along.length() > 0.99 {
            let named = [a, b].into_iter().enumerate().find_map(|(part, body)| {
                body.surfaces.iter().find_map(|(id, surface)| {
                    let direction = body.pose.transform_vector3(surface.direction);
                    (!matches!(surface.shape, Shape::Ball { .. })
                        && direction.dot(along).abs() >= PARALLEL * along.length())
                    .then(|| (part, id.clone()))
                })
            });
            if let Some((part, face)) = named {
                return vec![Suggestion::Slides { part, face }];
            }
        }
    }
    rests.sort_by(|a, b| b.0.total_cmp(&a.0));
    rests.truncate(3);
    rests
        .into_iter()
        .map(|(_, faces)| Suggestion::Rests { faces })
        .collect()
}

#[cfg(test)]
#[path = "../tests/unit/linkage.rs"]
mod tests;
