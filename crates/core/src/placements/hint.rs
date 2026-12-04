//! A pose hint: what the user's approved placement looked like, in a form
//! that survives a re-export of the part in another frame.
//!
//! Mates do not fix a placement. They often have several discrete
//! solutions (an axis flip, seated or not against another feature) and leave
//! free motion (a spin, a slide, a helix advance) whose value is arbitrary.
//! The hint records the part's INTRINSIC frame placed in the world: the
//! area centroid of its surface and the principal axes of the surface's
//! second moments. These are properties of the shape, so a re-export of the
//! same shape in another file frame has the same world intrinsic frame at
//! the same placement.
//!
//! * An axis is **degenerate** (not stored) when its eigenvalue is within
//!   5% of the largest of another's: a cylinder, a hex or a washer has no
//!   definite transverse axes.
//! * An axis has a **sign** only when the third moment along it is clearly
//!   non-zero (normalised skewness above 0.05). Without a sign the axis is a
//!   line and is compared as a line.
//!
//! The hint also keeps the exact world pose with a context: the digest of
//! the fingerprints of the part and of everything it depends on. While the
//! context is unchanged the file frames are unchanged, so the exact pose is
//! valid, and an unchanged placement is reproduced to the last digit,
//! free motion included.
use crate::mates::types::{Candidate, Freedom, Mesh, Pose};
use glam::{DQuat, DVec3};
use nalgebra::{Matrix3, SymmetricEigen};
use serde::{Deserialize, Serialize};

/// Axes closer than this share of the largest eigenvalue are degenerate.
const DEGENERATE: f64 = 0.05;
/// Normalised third moment below which an axis has no sign.
const SIGNED: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HintAxis {
    pub direction: [f64; 3],
    /// The direction (not just the line) is meaningful.
    pub signed: bool,
}

/// Centroid and principal axes (largest eigenvalue first); `None` marks a
/// degenerate axis. Local to the mesh, or posed in the world.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HintFrame {
    pub centroid: [f64; 3],
    pub axes: [Option<HintAxis>; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExactPose {
    pub pose: Pose,
    /// See [`context_digest`]: valid only while this equals the current one.
    pub context: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoseHint {
    /// The part's intrinsic frame in the world at approval.
    pub frame: HintFrame,
    /// A few surface points of the part in the world at approval (farthest
    /// point sampling, see [`SAMPLES`]). The intrinsic frame cannot see a
    /// turn about a degenerate axis or a flip of a nearly symmetric part (a
    /// hex nut turned by a few degrees, or upside down); these points can,
    /// because the new export's surface must pass through them.
    #[serde(default)]
    pub samples: Vec<[f64; 3]>,
    /// Surface points of the partners (merged, in the world) at approval.
    /// The frame, the samples and the exact pose are all in the world, so
    /// they mean something only while the partners still sit where they sat:
    /// when the current partners' surface passes through these points the
    /// world is unchanged (a re-export of a partner with another
    /// tessellation); when it does not (a partner re-exported in another
    /// frame) the hint is not used and the alternatives must coincide.
    #[serde(default)]
    pub upstream: Vec<[f64; 3]>,
    pub exact: Option<ExactPose>,
}

/// Partner surface points kept in a hint.
pub const UPSTREAM_SAMPLES: usize = 32;

/// Surface points kept in a hint.
pub const SAMPLES: usize = 48;

/// `count` vertices of the mesh spread over the part, by farthest point
/// sampling from the vertex farthest from the area centroid (the lowest
/// index among equals), in the mesh's coordinates. Deterministic.
fn sample_points(mesh: &Mesh, count: usize) -> Vec<DVec3> {
    if mesh.vertices.is_empty() {
        return Vec::new();
    }
    let centroid = HintFrame::of(mesh).centroid;
    let centroid = DVec3::from_array(centroid);
    let mut next = 0;
    let mut far = -1.0;
    for (i, v) in mesh.vertices.iter().enumerate() {
        let d = (*v - centroid).length_squared();
        if d > far {
            far = d;
            next = i;
        }
    }
    let mut nearest = vec![f64::INFINITY; mesh.vertices.len()];
    let mut out = Vec::new();
    while out.len() < count.min(mesh.vertices.len()) {
        let p = mesh.vertices[next];
        out.push(p);
        let mut best = -1.0;
        for (i, v) in mesh.vertices.iter().enumerate() {
            nearest[i] = nearest[i].min((*v - p).length_squared());
            if nearest[i] > best {
                best = nearest[i];
                next = i;
            }
        }
    }
    out
}

/// Stored numbers are rounded to a millionth (see `signature`).
fn q(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

fn q3(v: DVec3) -> [f64; 3] {
    [q(v.x), q(v.y), q(v.z)]
}

fn q9(x: f64) -> f64 {
    (x * 1e9).round() / 1e9
}

impl HintFrame {
    /// The intrinsic frame of a mesh, in its own coordinates.
    pub fn of(mesh: &Mesh) -> HintFrame {
        let mut area = 0.0;
        let mut first = DVec3::ZERO;
        let mut second = Matrix3::<f64>::zeros();
        let sample: Vec<(f64, DVec3)> = (0..mesh.triangles.len())
            .map(|t| {
                let [a, b, c] = mesh.corners(t);
                let w = mesh.area(t);
                let s = a + b + c;
                area += w;
                first += s / 3.0 * w;
                let outer = |u: DVec3, v: DVec3| {
                    Matrix3::new(
                        u.x * v.x,
                        u.x * v.y,
                        u.x * v.z,
                        u.y * v.x,
                        u.y * v.y,
                        u.y * v.z,
                        u.z * v.x,
                        u.z * v.y,
                        u.z * v.z,
                    )
                };
                second += (outer(a, a) + outer(b, b) + outer(c, c) + outer(s, s)) * (w / 12.0);
                (w, s / 3.0)
            })
            .collect();
        if area <= 0.0 {
            return HintFrame {
                centroid: [0.0; 3],
                axes: [None; 3],
            };
        }
        let centroid = first / area;
        let cov = second / area
            - Matrix3::new(
                centroid.x * centroid.x,
                centroid.x * centroid.y,
                centroid.x * centroid.z,
                centroid.y * centroid.x,
                centroid.y * centroid.y,
                centroid.y * centroid.z,
                centroid.z * centroid.x,
                centroid.z * centroid.y,
                centroid.z * centroid.z,
            );
        let eigen = SymmetricEigen::new(cov);
        let mut order = [0usize, 1, 2];
        order.sort_by(|a, b| eigen.eigenvalues[*b].total_cmp(&eigen.eigenvalues[*a]));
        let largest = eigen.eigenvalues[order[0]].max(1e-12);
        let mut axes = [None; 3];
        for (slot, &i) in order.iter().enumerate() {
            let value = eigen.eigenvalues[i];
            let degenerate = order
                .iter()
                .any(|&j| j != i && (eigen.eigenvalues[j] - value).abs() <= DEGENERATE * largest);
            if degenerate || value <= 1e-12 * largest {
                continue;
            }
            let column = eigen.eigenvectors.column(i);
            let mut u = DVec3::new(column[0], column[1], column[2]).normalize();
            let sigma = value.sqrt();
            let skew = sample
                .iter()
                .map(|(w, p)| w * (*p - centroid).dot(u).powi(3))
                .sum::<f64>()
                / (area * sigma.powi(3));
            let signed = skew.abs() > SIGNED;
            if skew < 0.0 {
                u = -u;
            }
            axes[slot] = Some(HintAxis {
                direction: q3(u),
                signed,
            });
        }
        HintFrame {
            centroid: q3(centroid),
            axes,
        }
    }

    /// The frame after the part is moved by `pose`.
    pub fn posed(&self, pose: &Pose) -> HintFrame {
        HintFrame {
            centroid: pose.apply(DVec3::from_array(self.centroid)).to_array(),
            axes: self.axes.map(|a| {
                a.map(|a| HintAxis {
                    direction: pose.apply_vector(DVec3::from_array(a.direction)).to_array(),
                    signed: a.signed,
                })
            }),
        }
    }

    fn rounded(&self) -> HintFrame {
        HintFrame {
            centroid: self.centroid.map(q),
            axes: self.axes.map(|a| {
                a.map(|a| HintAxis {
                    direction: a.direction.map(q),
                    signed: a.signed,
                })
            }),
        }
    }
}

impl PoseHint {
    /// The hint for `mesh` placed at `pose` in the world, with `partners` the
    /// merged partner mesh in the world (`Fixed::mesh`). `context` is
    /// [`context_of`] for the placement being saved.
    pub fn capture(mesh: &Mesh, pose: &Pose, context: Option<String>, partners: &Mesh) -> PoseHint {
        PoseHint {
            frame: HintFrame::of(mesh).posed(pose).rounded(),
            samples: sample_points(mesh, SAMPLES)
                .into_iter()
                .map(|p| q3(pose.apply(p)))
                .collect(),
            upstream: sample_points(partners, UPSTREAM_SAMPLES)
                .into_iter()
                .map(q3)
                .collect(),
            exact: context.map(|context| ExactPose {
                pose: Pose {
                    rotation: pose.rotation.map(q9),
                    translation: pose.translation.map(q9),
                },
                context,
            }),
        }
    }
}

/// How far `current` is from `hint`, as the worst displacement in mm of a
/// point of the part: the centroid distance plus the largest axis angle
/// times half the part's diagonal (a rotation by theta moves the far end of
/// the part by about theta times its radius). Axes are compared when both
/// frames have them; signed ones as directions, the rest as lines.
pub fn distance(hint: &HintFrame, current: &HintFrame, diagonal: f64) -> f64 {
    let moved = (DVec3::from_array(hint.centroid) - DVec3::from_array(current.centroid)).length();
    let mut angle = 0.0_f64;
    for (h, c) in hint.axes.iter().zip(&current.axes) {
        if let (Some(h), Some(c)) = (h, c) {
            let dot = DVec3::from_array(h.direction)
                .dot(DVec3::from_array(c.direction))
                .clamp(-1.0, 1.0);
            let dot = if h.signed && c.signed { dot } else { dot.abs() };
            angle = angle.max(dot.acos());
        }
    }
    moved + 0.5 * diagonal * angle
}

fn screw(c: DVec3, u: DVec3, lead: f64, theta: f64) -> Pose {
    let q = DQuat::from_axis_angle(u, theta);
    Pose::new(q, c - q * c + u * (lead * theta / std::f64::consts::TAU))
}

/// Move `candidate.pose` along its free motion, within range, to the point
/// nearest `hint` (see [`distance`], plus `extra`, which the caller uses for
/// the distance of the hint's surface points); returns that pose and its cost.
/// Slides are projected onto the hint's centroid; one spin or helix is
/// searched over a full turn (a helix over its range) by sampling and
/// refining. Several free spins (a ball joint) are left as they are. A spin
/// the hint cannot see (about a degenerate axis through the centroid) keeps
/// its representative value.
pub fn nearest_to_hint(
    candidate: &Candidate,
    local: &HintFrame,
    hint: &HintFrame,
    diagonal: f64,
    extra: &dyn Fn(&Pose) -> f64,
) -> (Pose, f64) {
    let cost = |pose: &Pose| distance(hint, &local.posed(pose), diagonal) + extra(pose);
    let mut pose = candidate.pose;
    let slides: Vec<(DVec3, Option<[f64; 2]>)> = candidate
        .free
        .iter()
        .filter_map(|f| match f {
            Freedom::Slide { direction, range } => Some((DVec3::from_array(*direction), *range)),
            _ => None,
        })
        .collect();
    let mut offsets = vec![0.0_f64; slides.len()];
    let turns: Vec<&Freedom> = candidate
        .free
        .iter()
        .filter(|f| !matches!(f, Freedom::Slide { .. }))
        .collect();
    let slide = |pose: &mut Pose, offsets: &mut [f64]| {
        for (i, (w, range)) in slides.iter().enumerate() {
            let here = pose.apply(DVec3::from_array(local.centroid));
            let want = (DVec3::from_array(hint.centroid) - here).dot(*w);
            let total = offsets[i] + want;
            let total = range.map_or(total, |[lo, hi]| total.clamp(lo.min(hi), hi.max(lo)));
            let step = total - offsets[i];
            offsets[i] = total;
            *pose = Pose::new(DQuat::IDENTITY, *w * step).then_after(pose);
        }
    };
    for _ in 0..2 {
        slide(&mut pose, &mut offsets);
        if let [turn] = turns.as_slice() {
            let (c, u, lead, theta_range, samples) = match turn {
                Freedom::Spin {
                    axis_point, axis, ..
                } => (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                    0.0,
                    [0.0, std::f64::consts::TAU],
                    72usize,
                ),
                Freedom::Helix {
                    axis_point,
                    axis,
                    lead,
                    range,
                } => {
                    let to_theta = std::f64::consts::TAU / lead;
                    let [a, b] = range.unwrap_or([-200.0, 200.0]);
                    let (a, b) = (a * to_theta, b * to_theta);
                    (
                        DVec3::from_array(*axis_point),
                        DVec3::from_array(*axis).normalize(),
                        *lead,
                        [a.min(b), a.max(b)],
                        if range.is_some() { 192 } else { 1024 },
                    )
                }
                Freedom::Slide { .. } => continue,
            };
            // `axis_point` and the pose are in the world: turn after `pose`.
            let at = |theta: f64| screw(c, u, lead, theta).then_after(&pose);
            let [lo, hi] = theta_range;
            let step = (hi - lo) / samples as f64;
            let mut best = (cost(&at(lo)), lo);
            for i in 1..=samples {
                let theta = lo + step * i as f64;
                if matches!(turn, Freedom::Spin { .. }) && i == samples {
                    break; // a full turn repeats the start
                }
                let value = cost(&at(theta));
                if value < best.0 - 1e-12 {
                    best = (value, theta);
                }
            }
            let (mut a, mut b) = ((best.1 - step).max(lo), (best.1 + step).min(hi));
            for _ in 0..40 {
                let (m1, m2) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
                let (c1, c2) = (cost(&at(m1)), cost(&at(m2)));
                if c1 < best.0 - 1e-12 {
                    best = (c1, m1);
                }
                if c2 < best.0 - 1e-12 {
                    best = (c2, m2);
                }
                if c1 < c2 {
                    b = m2;
                } else {
                    a = m1;
                }
            }
            pose = at(best.1);
        }
    }
    let d = cost(&pose);
    (pose, d)
}

/// Digest of the fingerprints of `root` (given as `root_fingerprint`) and of
/// every instance it depends on, transitively. `node(instance)` gives an
/// instance's fingerprint and its partners' instance ids. While the digest is
/// unchanged, no file frame upstream of the placement has changed.
pub fn context_digest(
    root: &str,
    root_fingerprint: &str,
    mut node: impl FnMut(&str) -> Option<(String, Vec<String>)>,
) -> String {
    let mut seen: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    seen.insert(root.to_string(), root_fingerprint.to_string());
    let mut queue: Vec<String> = node(root).map(|(_, p)| p).unwrap_or_default();
    while let Some(instance) = queue.pop() {
        if seen.contains_key(&instance) {
            continue;
        }
        let (fingerprint, partners) = node(&instance).unwrap_or_default();
        seen.insert(instance, fingerprint);
        queue.extend(partners);
    }
    let text: Vec<String> = seen.iter().map(|(i, f)| format!("{i}={f}")).collect();
    crate::portable::bytes_hash(text.join("\n").as_bytes())
}

/// The context of `instance` in `placements` (for [`PoseHint::capture`]).
pub fn context_of(placements: &[super::types::Placement], instance: &str) -> Option<String> {
    let find = |i: &str| placements.iter().find(|p| p.instance == i);
    let root = find(instance)?;
    Some(context_digest(instance, &root.part.fingerprint, |i| {
        find(i).map(|p| {
            (
                p.part.fingerprint.clone(),
                p.partners().iter().map(|q| q.instance.clone()).collect(),
            )
        })
    }))
}
