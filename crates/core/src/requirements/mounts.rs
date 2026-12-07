//! Mounting fit (rule `mounts`): can two parts, each modelled in its own
//! coordinates and possibly in different models, be bolted together through
//! their mounting openings?
//!
//! The worker reports each part's *mounting faces* (`mount_features`): planar
//! faces with the round holes and slots that open into them, in the face's own
//! 2D frame. This module decides the rest, deterministically and without any
//! shared coordinate system:
//!
//! 1. **Seat.** A face of A and a face of B are put flat against each other,
//!    normals opposed. B's 2D pattern is mirrored, because it is seen from the
//!    other side.
//! 2. **Register.** A rigid in-plane rotation and translation of B is searched
//!    so every opening of the smaller pattern gets a bolt through a distinct
//!    opening of the other: seeds align pairs of opening centres, then a
//!    fixed-step pattern search refines the pose.
//! 3. **Measure.** For one bolt of diameter `d` through openings with radii
//!    `r1`, `r2` (a slot is a capsule: its centre segment plus a radius), the
//!    best bolt position keeps `min(R1 - dist(x, s1), R2 - dist(x, s2))`
//!    as large as possible, with `Ri = ri - d/2`. That optimum is exactly
//!    `min(R1, R2)` when one allowance swallows the other, else
//!    `(R1 + R2 - D) / 2` with `D` the distance between the centre segments.
//!
//! The measured value is the worst bolt's clearance at the best seat over all
//! face pairs: positive means every bolt passes with that much play, negative
//! is how far the patterns miss. The best seat is one where the parts don't
//! run into each other, then one where every bolt passes, then the most
//! bolts, then the most play: more bolts that miss never beat fewer that fit
//! (an upside-down seat with more holes would otherwise win). Slots naturally give play along their
//! length. Same input, same answer: candidates are visited in sorted order and
//! ties keep the first.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One mounting opening in its face's 2D frame (mm).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Opening {
    Circle {
        c: [f64; 2],
        r: f64,
    },
    /// Stadium: the centre segment `p`–`q` swept by radius `r`.
    Slot {
        p: [f64; 2],
        q: [f64; 2],
        r: f64,
    },
    /// Arbitrary closed 2D opening polygon (counter-clockwise or clockwise).
    Polygon {
        pts: Vec<[f64; 2]>,
    },
}

/// Axis-aligned bounding box in a part's own 3D coordinates (mm).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct PartBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// A planar face with openings, as `mount_features` reports it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct MountFace {
    /// Outward normal and in-plane axes (world, right-handed: `u × v = n`).
    pub normal: [f64; 3],
    #[serde(default)]
    pub u: Option<[f64; 3]>,
    #[serde(default)]
    pub origin: [f64; 3],
    #[serde(default)]
    pub label: Option<String>,
    pub openings: Vec<Opening>,
}

/// Worker payload of `mount_features` for one side.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct MountFeatures {
    #[serde(default)]
    pub faces: Vec<MountFace>,
    #[serde(default)]
    pub boxes: Vec<PartBox>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Capsule {
    p: [f64; 2],
    q: [f64; 2],
    r: f64,
}

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Capsule(Capsule),
    Polygon(Vec<[f64; 2]>),
}

impl Shape {
    fn of(o: &Opening) -> Self {
        match o {
            Opening::Circle { c, r } => Shape::Capsule(Capsule {
                p: *c,
                q: *c,
                r: *r,
            }),
            Opening::Slot { p, q, r } => Shape::Capsule(Capsule {
                p: *p,
                q: *q,
                r: *r,
            }),
            Opening::Polygon { pts } => Shape::Polygon(pts.clone()),
        }
    }

    fn centre(&self) -> [f64; 2] {
        match self {
            Shape::Capsule(k) => [(k.p[0] + k.q[0]) / 2.0, (k.p[1] + k.q[1]) / 2.0],
            Shape::Polygon(pts) => polygon_centre(pts),
        }
    }

    fn scale(&self) -> f64 {
        match self {
            Shape::Capsule(k) => k.r,
            Shape::Polygon(pts) => {
                if pts.is_empty() {
                    return 0.0;
                }
                let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
                let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
                for p in pts {
                    min_x = min_x.min(p[0]);
                    max_x = max_x.max(p[0]);
                    min_y = min_y.min(p[1]);
                    max_y = max_y.max(p[1]);
                }
                ((max_x - min_x).hypot(max_y - min_y)) / 2.0
            }
        }
    }

    fn signed_distance(&self, x: [f64; 2]) -> f64 {
        match self {
            Shape::Capsule(k) => k.r - point_segment(x, k.p, k.q),
            Shape::Polygon(pts) => polygon_signed_distance(x, pts),
        }
    }
}

/// The best seat found.
#[derive(Clone, Debug, PartialEq)]
pub struct MountFit {
    /// Worst bolt clearance (mm); negative when the patterns miss.
    pub margin: f64,
    /// Bolts the seat places (openings of the smaller pattern).
    pub bolts: usize,
    /// Indices into the two sides' faces.
    pub face_a: usize,
    pub face_b: usize,
    /// In-plane pose of B on A: rotation (rad) and translation (mm).
    pub angle: f64,
    pub offset: [f64; 2],
    /// Whether the parts' 3D boxes overlap (> 0.5 mm) in this seated pose.
    pub interferes: bool,
}

impl MountFit {
    /// One line for the result: which faces, how many bolts, how much play.
    pub fn describe(&self, a: &MountFeatures, b: &MountFeatures) -> String {
        let name = |f: &MountFeatures, i: usize| {
            f.faces
                .get(i)
                .and_then(|f| f.label.clone())
                .unwrap_or_else(|| format!("face {}", i + 1))
        };
        let suffix = if self.interferes {
            "; the parts also run into each other in this position"
        } else {
            ""
        };
        let bolts = format!(
            "{} {}",
            self.bolts,
            if self.bolts == 1 { "bolt" } else { "bolts" }
        );
        let fit = if self.margin < 0.0 {
            format!(
                "the holes do not line up: the worst bolt misses by {:.2} mm",
                -self.margin
            )
        } else {
            format!(
                "every bolt passes with at least {:.2} mm of play",
                self.margin
            )
        };
        format!(
            "Best fit: {} seated on {} with {bolts}; {fit}{suffix}.",
            name(b, self.face_b),
            name(a, self.face_a),
        )
    }
}

/// How the best seat looks in 3D, for showing it: everything in A's model
/// coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MountSeat {
    /// B's model coordinates into A's: row-major rotation, then translation.
    pub rotation: [[f64; 3]; 3],
    pub translation: [f64; 3],
    /// Outward normal of A's seated face (the bolt axis).
    pub normal: [f64; 3],
    pub face_a: String,
    pub face_b: String,
    /// Opening outlines on the seated faces.
    pub holes_a: Vec<Vec<[f64; 3]>>,
    pub holes_b: Vec<Vec<[f64; 3]>>,
    /// One bolt per opening of the smaller pattern, at its best position.
    pub bolts: Vec<MountBolt>,
    /// Bolt diameter (mm); 0 when the requirement names no size.
    pub bolt_diameter: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MountBolt {
    /// Centre on the seated face.
    pub at: [f64; 3],
    /// Clearance of this bolt (mm); negative when it misses.
    pub clearance: f64,
}

/// Outline of an opening in its face's 2D frame.
fn outline(shape: &Shape) -> Vec<[f64; 2]> {
    match shape {
        Shape::Polygon(pts) => pts.clone(),
        Shape::Capsule(k) => {
            let d = sub(k.q, k.p);
            let base = if norm(d) > 1e-9 {
                d[1].atan2(d[0])
            } else {
                0.0
            };
            let half = 16;
            let mut out = Vec::with_capacity(2 * half + 2);
            for (centre, start) in [
                (k.q, base - std::f64::consts::FRAC_PI_2),
                (k.p, base + std::f64::consts::FRAC_PI_2),
            ] {
                for i in 0..=half {
                    let t = start + std::f64::consts::PI * i as f64 / half as f64;
                    out.push([centre[0] + k.r * t.cos(), centre[1] + k.r * t.sin()]);
                }
            }
            out
        }
    }
}

/// Where a bolt through both openings has the most room.
fn bolt_spot(a: &Shape, b: &Shape) -> [f64; 2] {
    let eval = |x: [f64; 2]| a.signed_distance(x).min(b.signed_distance(x));
    let (ca, cb) = (a.centre(), b.centre());
    let mut best_x = [(ca[0] + cb[0]) * 0.5, (ca[1] + cb[1]) * 0.5];
    let mut best = eval(best_x);
    for cand in [ca, cb] {
        let v = eval(cand);
        if v > best {
            best = v;
            best_x = cand;
        }
    }
    let mut step = a.scale().max(b.scale()).max(0.5) * 0.5;
    while step >= 1e-4 {
        let mut improved = false;
        for dir in [[step, 0.0], [-step, 0.0], [0.0, step], [0.0, -step]] {
            let cand = [best_x[0] + dir[0], best_x[1] + dir[1]];
            let v = eval(cand);
            if v > best + 1e-12 {
                best = v;
                best_x = cand;
                improved = true;
            }
        }
        if !improved {
            step *= 0.5;
        }
    }
    best_x
}

impl MountFit {
    /// The seat in 3D: B's placement on A, both opening patterns and every bolt.
    pub fn seat(&self, a: &MountFeatures, b: &MountFeatures, bolt_diameter: f64) -> MountSeat {
        let (fa, fb) = (&a.faces[self.face_a], &b.faces[self.face_b]);
        let pose = Pose {
            angle: self.angle,
            offset: self.offset,
        };
        let (ua, va, na) = face_frame(fa);
        let (ub, vb, nb) = face_frame(fb);
        let (s, c) = pose.angle.sin_cos();
        // Where B's face axes land in A (the same map as the interference check).
        let ub_in_a = add3(scale3(ua, c), scale3(va, s));
        let vb_in_a = add3(scale3(ua, s), scale3(va, -c));
        let nb_in_a = scale3(na, -1.0);
        let origin_b_in_a = add3(
            fa.origin,
            add3(scale3(ua, pose.offset[0]), scale3(va, pose.offset[1])),
        );
        // R = [ub_in_a vb_in_a nb_in_a] * [ub vb nb]^T
        let mut rotation = [[0.0; 3]; 3];
        for (r, row) in rotation.iter_mut().enumerate() {
            for (k, cell) in row.iter_mut().enumerate() {
                *cell = ub_in_a[r] * ub[k] + vb_in_a[r] * vb[k] + nb_in_a[r] * nb[k];
            }
        }
        let rotated_origin: [f64; 3] = std::array::from_fn(|r| dot3(rotation[r], fb.origin));
        let translation = sub3(origin_b_in_a, rotated_origin);
        let lift = |x: [f64; 2]| add3(fa.origin, add3(scale3(ua, x[0]), scale3(va, x[1])));
        let ca: Vec<Shape> = fa
            .openings
            .iter()
            .take(MAX_OPENINGS)
            .map(Shape::of)
            .collect();
        let cb: Vec<Shape> = fb
            .openings
            .iter()
            .take(MAX_OPENINGS)
            .map(|o| pose.shape(&Shape::of(o)))
            .collect();
        let bolt = (bolt_diameter / 2.0).max(0.0);
        let (smaller, other) = if cb.len() < ca.len() {
            (&cb, &ca)
        } else {
            (&ca, &cb)
        };
        let fits: Vec<Vec<f64>> = smaller
            .iter()
            .map(|x| other.iter().map(|y| bolt_clearance(x, y, bolt)).collect())
            .collect();
        let bolts = match_threshold(&fits, other.len(), self.margin - 1e-9)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter_map(|(j, row)| row.map(|i| (i, j)))
            .map(|(i, j)| MountBolt {
                at: lift(bolt_spot(&smaller[i], &other[j])),
                clearance: fits[i][j],
            })
            .collect();
        let name =
            |f: &MountFace, i: usize| f.label.clone().unwrap_or_else(|| format!("face {}", i + 1));
        MountSeat {
            rotation,
            translation,
            normal: na,
            face_a: name(fa, self.face_a),
            face_b: name(fb, self.face_b),
            holes_a: ca
                .iter()
                .map(|k| outline(k).into_iter().map(lift).collect())
                .collect(),
            holes_b: cb
                .iter()
                .map(|k| outline(k).into_iter().map(lift).collect())
                .collect(),
            bolts,
            bolt_diameter,
        }
    }
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn norm(a: [f64; 2]) -> f64 {
    dot(a, a).sqrt()
}

fn point_segment(x: [f64; 2], p: [f64; 2], q: [f64; 2]) -> f64 {
    let d = sub(q, p);
    let len2 = dot(d, d);
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (dot(sub(x, p), d) / len2).clamp(0.0, 1.0)
    };
    norm(sub(x, [p[0] + d[0] * t, p[1] + d[1] * t]))
}

fn segments_cross(p1: [f64; 2], q1: [f64; 2], p2: [f64; 2], q2: [f64; 2]) -> bool {
    let d1 = cross(sub(q1, p1), sub(p2, p1));
    let d2 = cross(sub(q1, p1), sub(q2, p1));
    let d3 = cross(sub(q2, p2), sub(p1, p2));
    let d4 = cross(sub(q2, p2), sub(q1, p2));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Distance between two 2D segments (points are zero-length segments).
fn segment_distance(a: &Capsule, b: &Capsule) -> f64 {
    if segments_cross(a.p, a.q, b.p, b.q) {
        return 0.0;
    }
    point_segment(a.p, b.p, b.q)
        .min(point_segment(a.q, b.p, b.q))
        .min(point_segment(b.p, a.p, a.q))
        .min(point_segment(b.q, a.p, a.q))
}

fn polygon_centre(pts: &[[f64; 2]]) -> [f64; 2] {
    if pts.is_empty() {
        return [0.0, 0.0];
    }
    let (mut area2, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..pts.len() {
        let p = pts[i];
        let q = pts[(i + 1) % pts.len()];
        let c = cross(p, q);
        area2 += c;
        cx += (p[0] + q[0]) * c;
        cy += (p[1] + q[1]) * c;
    }
    if area2.abs() > 1e-12 {
        [cx / (3.0 * area2), cy / (3.0 * area2)]
    } else {
        let n = pts.len() as f64;
        let sum = pts
            .iter()
            .fold([0.0, 0.0], |acc, p| [acc[0] + p[0], acc[1] + p[1]]);
        [sum[0] / n, sum[1] / n]
    }
}

fn point_in_polygon(x: [f64; 2], pts: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (a[1] > x[1]) != (b[1] > x[1]) {
            let t = (x[1] - a[1]) / (b[1] - a[1]);
            if x[0] < a[0] + t * (b[0] - a[0]) {
                inside = !inside;
            }
        }
    }
    inside
}

fn polygon_signed_distance(x: [f64; 2], pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return f64::NEG_INFINITY;
    }
    let mut d = f64::INFINITY;
    for i in 0..pts.len() {
        d = d.min(point_segment(x, pts[i], pts[(i + 1) % pts.len()]));
    }
    if point_in_polygon(x, pts) { d } else { -d }
}

/// Clearance of the best-placed bolt of radius `bolt` through both openings.
fn capsule_bolt_clearance(a: &Capsule, b: &Capsule, bolt: f64) -> f64 {
    let (ra, rb) = (a.r - bolt, b.r - bolt);
    let d = segment_distance(a, b);
    if d <= (ra - rb).abs() {
        ra.min(rb)
    } else {
        (ra + rb - d) / 2.0
    }
}

fn bolt_clearance(a: &Shape, b: &Shape, bolt: f64) -> f64 {
    if let (Shape::Capsule(ka), Shape::Capsule(kb)) = (a, b) {
        return capsule_bolt_clearance(ka, kb, bolt);
    }
    let ca = a.centre();
    let cb = b.centre();
    let mid = [(ca[0] + cb[0]) * 0.5, (ca[1] + cb[1]) * 0.5];
    let eval = |x: [f64; 2]| a.signed_distance(x).min(b.signed_distance(x));
    let mut best_x = mid;
    let mut best = eval(best_x);
    for cand in [ca, cb] {
        let v = eval(cand);
        if v > best {
            best = v;
            best_x = cand;
        }
    }
    let mut step = a.scale().max(b.scale()).max(0.5) * 0.5;
    for _ in 0..24 {
        if step < 1e-4 {
            break;
        }
        let mut improved = false;
        for dir in [[step, 0.0], [-step, 0.0], [0.0, step], [0.0, -step]] {
            let cand = [best_x[0] + dir[0], best_x[1] + dir[1]];
            let v = eval(cand);
            if v > best + 1e-12 {
                best = v;
                best_x = cand;
                improved = true;
            }
        }
        if !improved {
            step *= 0.5;
        }
    }
    best - bolt
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    angle: f64,
    offset: [f64; 2],
}

impl Pose {
    /// B's mirrored face coordinates into A's face frame.
    fn apply(&self, x: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.angle.sin_cos();
        let m = [x[0], -x[1]];
        [
            c * m[0] - s * m[1] + self.offset[0],
            s * m[0] + c * m[1] + self.offset[1],
        ]
    }
    fn shape(&self, s: &Shape) -> Shape {
        match s {
            Shape::Capsule(k) => Shape::Capsule(Capsule {
                p: self.apply(k.p),
                q: self.apply(k.q),
                r: k.r,
            }),
            Shape::Polygon(pts) => Shape::Polygon(pts.iter().map(|&p| self.apply(p)).collect()),
        }
    }
}

/// A matching of every row to a distinct column with value >= `threshold`:
/// for each column, the row it takes.
fn match_threshold(fits: &[Vec<f64>], m: usize, threshold: f64) -> Option<Vec<Option<usize>>> {
    fn dfs(
        i: usize,
        fits: &[Vec<f64>],
        threshold: f64,
        seen: &mut [bool],
        match_r: &mut [Option<usize>],
    ) -> bool {
        for (j, &val) in fits[i].iter().enumerate() {
            if val < threshold || seen[j] {
                continue;
            }
            seen[j] = true;
            if match_r[j].is_none_or(|prev| dfs(prev, fits, threshold, seen, match_r)) {
                match_r[j] = Some(i);
                return true;
            }
        }
        false
    }
    let mut match_r = vec![None; m];
    for i in 0..fits.len() {
        let mut seen = vec![false; m];
        if !dfs(i, fits, threshold, &mut seen, &mut match_r) {
            return None;
        }
    }
    Some(match_r)
}

fn can_match_threshold(fits: &[Vec<f64>], m: usize, threshold: f64) -> bool {
    match_threshold(fits, m, threshold).is_some()
}

/// Worst bolt clearance of a pose: exact optimal bottleneck bipartite matching
/// pairing every opening of the smaller pattern with a distinct partner.
fn pose_margin(a: &[Shape], b: &[Shape], pose: &Pose, bolt: f64) -> f64 {
    let moved: Vec<Shape> = b.iter().map(|s| pose.shape(s)).collect();
    let (bolts, others): (&[Shape], &[Shape]) = if moved.len() < a.len() {
        (&moved, a)
    } else {
        (a, &moved)
    };
    if bolts.is_empty() || others.len() < bolts.len() {
        return f64::NEG_INFINITY;
    }
    let mut fits = Vec::with_capacity(bolts.len());
    let mut values = Vec::with_capacity(bolts.len() * others.len());
    for x in bolts {
        let mut row = Vec::with_capacity(others.len());
        for y in others {
            let v = bolt_clearance(x, y, bolt);
            row.push(v);
            if v.is_finite() {
                values.push(v);
            }
        }
        fits.push(row);
    }
    if values.is_empty() {
        return f64::NEG_INFINITY;
    }
    values.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    values.dedup();
    let (mut lo, mut hi) = (0usize, values.len() - 1);
    let mut best = f64::NEG_INFINITY;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        if can_match_threshold(&fits, others.len(), values[mid]) {
            best = values[mid];
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
}

/// Seeds: align a fixed pair of A-side centres with every ordered pair of
/// B-side centres (and the mirror role when B is the smaller side).
fn seeds(a: &[Shape], b: &[Shape]) -> Vec<Pose> {
    let ac: Vec<[f64; 2]> = a.iter().map(Shape::centre).collect();
    // B centres as they land with angle 0 and no offset (mirrored).
    let identity = Pose {
        angle: 0.0,
        offset: [0.0, 0.0],
    };
    let bc: Vec<[f64; 2]> = b.iter().map(|k| identity.apply(k.centre())).collect();
    let mut out = Vec::new();
    // One reference opening, and the one farthest from it.
    let anchor = |pts: &[[f64; 2]]| -> (usize, Option<usize>) {
        let far = (1..pts.len()).max_by(|&i, &j| {
            norm(sub(pts[i], pts[0]))
                .partial_cmp(&norm(sub(pts[j], pts[0])))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(j.cmp(&i))
        });
        (0, far)
    };
    let align = |p1: [f64; 2], p2: Option<[f64; 2]>, q1: [f64; 2], q2: Option<[f64; 2]>| {
        let angle = match (p2, q2) {
            (Some(p2), Some(q2)) => {
                let (dp, dq) = (sub(p2, p1), sub(q2, q1));
                dp[1].atan2(dp[0]) - dq[1].atan2(dq[0])
            }
            _ => 0.0,
        };
        let (s, c) = angle.sin_cos();
        let rq = [c * q1[0] - s * q1[1], s * q1[0] + c * q1[1]];
        Pose {
            angle,
            offset: sub(p1, rq),
        }
    };
    if a.len() <= b.len() {
        let (i1, i2) = anchor(&ac);
        for j1 in 0..bc.len() {
            match i2 {
                None => out.push(align(ac[i1], None, bc[j1], None)),
                Some(i2) => {
                    for j2 in (0..bc.len()).filter(|&j| j != j1) {
                        out.push(align(ac[i1], Some(ac[i2]), bc[j1], Some(bc[j2])));
                    }
                }
            }
        }
    } else {
        let (j1, j2) = anchor(&bc);
        for i1 in 0..ac.len() {
            match j2 {
                None => out.push(align(ac[i1], None, bc[j1], None)),
                Some(j2) => {
                    for i2 in (0..ac.len()).filter(|&i| i != i1) {
                        out.push(align(ac[i1], Some(ac[i2]), bc[j1], Some(bc[j2])));
                    }
                }
            }
        }
    }
    out
}

/// Fixed-step pattern search over (angle, x, y), maximising the margin.
fn refine(a: &[Shape], b: &[Shape], start: Pose, bolt: f64, scale: f64) -> (Pose, f64) {
    let mut pose = start;
    let mut best = pose_margin(a, b, &pose, bolt);
    let mut step_t = scale.max(0.5);
    let mut step_a = 0.05;
    for _ in 0..600 {
        if step_t < 1e-5 {
            break;
        }
        let candidates = [
            Pose {
                angle: pose.angle + step_a,
                ..pose
            },
            Pose {
                angle: pose.angle - step_a,
                ..pose
            },
            Pose {
                offset: [pose.offset[0] + step_t, pose.offset[1]],
                ..pose
            },
            Pose {
                offset: [pose.offset[0] - step_t, pose.offset[1]],
                ..pose
            },
            Pose {
                offset: [pose.offset[0], pose.offset[1] + step_t],
                ..pose
            },
            Pose {
                offset: [pose.offset[0], pose.offset[1] - step_t],
                ..pose
            },
        ];
        let mut moved = false;
        for c in candidates {
            let m = pose_margin(a, b, &c, bolt);
            if m > best + 1e-12 {
                best = m;
                pose = c;
                moved = true;
            }
        }
        if !moved {
            step_t /= 2.0;
            step_a /= 2.0;
        }
    }
    (pose, best)
}

/// Openings used per face: the solver is quadratic in them.
pub const MAX_OPENINGS: usize = 48;
/// Seeds refined per face pair.
const REFINED: usize = 6;

fn solve_faces(a: &MountFace, b: &MountFace, bolt: f64) -> Option<(Pose, f64, usize)> {
    let ca: Vec<Shape> = a
        .openings
        .iter()
        .take(MAX_OPENINGS)
        .map(Shape::of)
        .collect();
    let cb: Vec<Shape> = b
        .openings
        .iter()
        .take(MAX_OPENINGS)
        .map(Shape::of)
        .collect();
    if ca.is_empty() || cb.is_empty() {
        return None;
    }
    let mut scored: Vec<(f64, usize, Pose)> = seeds(&ca, &cb)
        .into_iter()
        .enumerate()
        .map(|(i, p)| (pose_margin(&ca, &cb, &p, bolt), i, p))
        .collect();
    scored.sort_by(|x, y| {
        y.0.partial_cmp(&x.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(x.1.cmp(&y.1))
    });
    let scale = ca
        .iter()
        .chain(&cb)
        .map(Shape::scale)
        .fold(0.0_f64, f64::max)
        / 2.0;
    let mut best: Option<(Pose, f64)> = None;
    for (_, _, seed) in scored.into_iter().take(REFINED) {
        let (pose, m) = refine(&ca, &cb, seed, bolt, scale);
        if best.as_ref().is_none_or(|(_, b)| m > *b + 1e-9) {
            best = Some((pose, m));
        }
    }
    best.map(|(p, m)| (p, m, ca.len().min(cb.len())))
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}
fn unit3(a: [f64; 3]) -> [f64; 3] {
    let l = norm3(a);
    if l > 0.0 {
        scale3(a, 1.0 / l)
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn face_frame(face: &MountFace) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let n = unit3(face.normal);
    let u = match face.u {
        Some(u) if norm3(u) > 1e-9 => {
            let proj = sub3(u, scale3(n, dot3(u, n)));
            if norm3(proj) > 1e-9 {
                unit3(proj)
            } else {
                default_u(n)
            }
        }
        _ => default_u(n),
    };
    let v = cross3(n, u);
    (u, v, n)
}

fn default_u(n: [f64; 3]) -> [f64; 3] {
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let pick = axes
        .into_iter()
        .min_by(|a, b| {
            dot3(*a, n)
                .abs()
                .partial_cmp(&dot3(*b, n).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap();
    unit3(sub3(pick, scale3(n, dot3(pick, n))))
}

struct Obb {
    c: [f64; 3],
    axes: [[f64; 3]; 3],
    ext: [f64; 3],
}

fn obb_overlap_depth(a: &Obb, b: &Obb) -> f64 {
    let t = sub3(b.c, a.c);
    let mut min_pen = f64::INFINITY;
    let mut test_axis = |axis: [f64; 3]| -> bool {
        let l = norm3(axis);
        if l < 1e-9 {
            return true;
        }
        let l_inv = 1.0 / l;
        let n = scale3(axis, l_inv);
        let dist = dot3(t, n).abs();
        let ra = a.ext[0] * dot3(a.axes[0], n).abs()
            + a.ext[1] * dot3(a.axes[1], n).abs()
            + a.ext[2] * dot3(a.axes[2], n).abs();
        let rb = b.ext[0] * dot3(b.axes[0], n).abs()
            + b.ext[1] * dot3(b.axes[1], n).abs()
            + b.ext[2] * dot3(b.axes[2], n).abs();
        let pen = ra + rb - dist;
        if pen <= 0.0 {
            return false;
        }
        min_pen = min_pen.min(pen);
        true
    };
    for axis in a.axes.into_iter().chain(b.axes) {
        if !test_axis(axis) {
            return 0.0;
        }
    }
    for aa in a.axes {
        for ba in b.axes {
            if !test_axis(cross3(aa, ba)) {
                return 0.0;
            }
        }
    }
    min_pen
}

/// Check if any box of B (transformed to seat `face_b` onto `face_a` at `pose`)
/// penetrates any box of A by more than `0.5 mm`.
fn has_3d_interference(
    fa: &MountFace,
    fb: &MountFace,
    pose: &Pose,
    boxes_a: &[PartBox],
    boxes_b: &[PartBox],
) -> bool {
    if boxes_a.is_empty() || boxes_b.is_empty() {
        return false;
    }
    let (ua, va, na) = face_frame(fa);
    let (ub, vb, nb) = face_frame(fb);
    let (s, c) = pose.angle.sin_cos();
    let ub_in_a = add3(scale3(ua, c), scale3(va, s));
    let vb_in_a = add3(scale3(ua, s), scale3(va, -c));
    let nb_in_a = scale3(na, -1.0);
    let origin_b_in_a = add3(
        fa.origin,
        add3(scale3(ua, pose.offset[0]), scale3(va, pose.offset[1])),
    );
    let map_pt = |p: [f64; 3]| -> [f64; 3] {
        let d = sub3(p, fb.origin);
        let x = dot3(d, ub);
        let y = dot3(d, vb);
        let z = dot3(d, nb);
        add3(
            origin_b_in_a,
            add3(
                scale3(ub_in_a, x),
                add3(scale3(vb_in_a, y), scale3(nb_in_a, z)),
            ),
        )
    };
    let map_dir = |d: [f64; 3]| -> [f64; 3] {
        let x = dot3(d, ub);
        let y = dot3(d, vb);
        let z = dot3(d, nb);
        add3(
            scale3(ub_in_a, x),
            add3(scale3(vb_in_a, y), scale3(nb_in_a, z)),
        )
    };
    let axes_b = [
        map_dir([1.0, 0.0, 0.0]),
        map_dir([0.0, 1.0, 0.0]),
        map_dir([0.0, 0.0, 1.0]),
    ];
    let obbs_a: Vec<Obb> = boxes_a
        .iter()
        .map(|b| Obb {
            c: [
                (b.min[0] + b.max[0]) * 0.5,
                (b.min[1] + b.max[1]) * 0.5,
                (b.min[2] + b.max[2]) * 0.5,
            ],
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            ext: [
                (b.max[0] - b.min[0]) * 0.5,
                (b.max[1] - b.min[1]) * 0.5,
                (b.max[2] - b.min[2]) * 0.5,
            ],
        })
        .collect();
    for bb in boxes_b {
        let cb_local = [
            (bb.min[0] + bb.max[0]) * 0.5,
            (bb.min[1] + bb.max[1]) * 0.5,
            (bb.min[2] + bb.max[2]) * 0.5,
        ];
        let obb_b = Obb {
            c: map_pt(cb_local),
            axes: axes_b,
            ext: [
                (bb.max[0] - bb.min[0]) * 0.5,
                (bb.max[1] - bb.min[1]) * 0.5,
                (bb.max[2] - bb.min[2]) * 0.5,
            ],
        };
        for obb_a in &obbs_a {
            if obb_overlap_depth(obb_a, &obb_b) > 0.5 {
                return true;
            }
        }
    }
    false
}

/// Best seat over every face pair, or `None` when a side has no face with
/// openings. `bolt_diameter` is 0 when no size was given: the check then only
/// asks that the openings overlap.
pub fn solve(a: &MountFeatures, b: &MountFeatures, bolt_diameter: f64) -> Option<MountFit> {
    let bolt = (bolt_diameter / 2.0).max(0.0);
    let mut best: Option<MountFit> = None;
    for (ia, fa) in a.faces.iter().enumerate() {
        for (ib, fb) in b.faces.iter().enumerate() {
            let Some((pose, margin, bolts)) = solve_faces(fa, fb, bolt) else {
                continue;
            };
            let interferes = has_3d_interference(fa, fb, &pose, &a.boxes, &b.boxes);
            // Non-interfering seats beat interfering ones; then a seat where every
            // bolt passes beats one that misses (more bolts that miss is no better
            // fit); then more bolts, then more play.
            let fits = margin >= 0.0;
            let better = best.as_ref().is_none_or(|cur| {
                let cur_fits = cur.margin >= 0.0;
                (!interferes && cur.interferes)
                    || (interferes == cur.interferes
                        && ((fits && !cur_fits)
                            || (fits == cur_fits
                                && (bolts > cur.bolts
                                    || (bolts == cur.bolts && margin > cur.margin + 1e-9)))))
            });
            if better {
                best = Some(MountFit {
                    margin,
                    bolts,
                    face_a: ia,
                    face_b: ib,
                    angle: pose.angle,
                    offset: pose.offset,
                    interferes,
                });
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(openings: Vec<Opening>) -> MountFeatures {
        MountFeatures {
            faces: vec![MountFace {
                normal: [0.0, 0.0, 1.0],
                u: None,
                origin: [0.0; 3],
                label: None,
                openings,
            }],
            boxes: vec![],
        }
    }
    fn hole(x: f64, y: f64, r: f64) -> Opening {
        Opening::Circle { c: [x, y], r }
    }
    fn slot(p: [f64; 2], q: [f64; 2], r: f64) -> Opening {
        Opening::Slot { p, q, r }
    }

    #[test]
    fn a_seat_that_fits_beats_more_bolts_that_miss() {
        let side = |faces: Vec<Vec<Opening>>| MountFeatures {
            faces: faces
                .into_iter()
                .map(|openings| MountFace {
                    normal: [0.0, 0.0, 1.0],
                    u: None,
                    origin: [0.0; 3],
                    label: None,
                    openings,
                })
                .collect(),
            boxes: vec![],
        };
        // Face 0 pair: three holes each, patterns that cannot line up.
        // Face 1 pair: two holes 40 mm apart on both, a clean fit.
        let a = side(vec![
            vec![
                hole(0.0, 0.0, 4.5),
                hole(50.0, 0.0, 4.5),
                hole(0.0, 50.0, 4.5),
            ],
            vec![hole(0.0, 0.0, 4.5), hole(40.0, 0.0, 4.5)],
        ]);
        let b = side(vec![
            vec![
                hole(0.0, 0.0, 4.5),
                hole(30.0, 0.0, 4.5),
                hole(0.0, 80.0, 4.5),
            ],
            vec![hole(0.0, 0.0, 4.5), hole(40.0, 0.0, 4.5)],
        ]);
        let fit = solve(&a, &b, 8.0).unwrap();
        assert_eq!((fit.face_a, fit.face_b, fit.bolts), (1, 1, 2), "{fit:?}");
        assert!(fit.margin >= 0.0, "{fit:?}");
    }

    #[test]
    fn single_bolt_formula() {
        let a = Shape::of(&hole(0.0, 0.0, 4.5));
        let b = Shape::of(&hole(0.0, 0.0, 4.5));
        assert!((bolt_clearance(&a, &b, 4.0) - 0.5).abs() < 1e-12);
        // Offset by 0.6: the bolt sits between the two allowances.
        let b = Shape::of(&hole(0.6, 0.0, 4.5));
        assert!((bolt_clearance(&a, &b, 4.0) - 0.2).abs() < 1e-12);
        // A slot gives play along its length.
        let s = Shape::of(&slot([-10.0, 0.0], [10.0, 0.0], 4.5));
        let b = Shape::of(&hole(7.0, 0.0, 4.5));
        assert!((bolt_clearance(&s, &b, 4.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn matching_patterns_in_different_frames_fit() {
        // A: four M8 clearance holes (9 mm) on a 40 x 30 rectangle.
        let a = face(vec![
            hole(0.0, 0.0, 4.5),
            hole(40.0, 0.0, 4.5),
            hole(40.0, 30.0, 4.5),
            hole(0.0, 30.0, 4.5),
        ]);
        // B: the same pattern rotated 30°, moved, and seen from the other
        // side (mirrored in y), as an independently modelled part would be.
        let (s, c) = 0.5_f64.sin_cos();
        let place = |x: f64, y: f64| {
            let (x, y) = (c * x - s * y + 100.0, s * x + c * y - 20.0);
            hole(x, -y, 4.5)
        };
        let b = face(vec![
            place(0.0, 30.0),
            place(40.0, 0.0),
            place(0.0, 0.0),
            place(40.0, 30.0),
        ]);
        let fit = solve(&a, &b, 8.0).unwrap();
        assert_eq!(fit.bolts, 4);
        assert!((fit.margin - 0.5).abs() < 1e-4, "{fit:?}");
    }

    fn rotated_pattern() -> (MountFeatures, MountFeatures) {
        let a = face(vec![
            hole(0.0, 0.0, 4.5),
            hole(40.0, 0.0, 4.5),
            hole(40.0, 30.0, 4.5),
            hole(0.0, 30.0, 4.5),
        ]);
        let (s, c) = 0.5_f64.sin_cos();
        let place = |x: f64, y: f64| {
            let (x, y) = (c * x - s * y + 100.0, s * x + c * y - 20.0);
            hole(x, -y, 4.5)
        };
        let b = face(vec![
            place(0.0, 30.0),
            place(40.0, 0.0),
            place(0.0, 0.0),
            place(40.0, 30.0),
        ]);
        (a, b)
    }

    fn centres(f: &MountFeatures) -> Vec<[f64; 2]> {
        f.faces[0]
            .openings
            .iter()
            .map(|o| match o {
                Opening::Circle { c, .. } => *c,
                _ => panic!("circles only"),
            })
            .collect()
    }

    #[test]
    fn seat_maps_b_holes_onto_a_holes() {
        let (a, b) = rotated_pattern();
        let fit = solve(&a, &b, 8.0).unwrap();
        let seat = fit.seat(&a, &b, 8.0);
        assert_eq!(seat.bolts.len(), 4);
        for bolt in &seat.bolts {
            assert!(bolt.clearance >= fit.margin - 1e-6, "{bolt:?} {fit:?}");
        }
        let min = seat
            .bolts
            .iter()
            .map(|b| b.clearance)
            .fold(f64::INFINITY, f64::min);
        assert!((min - fit.margin).abs() < 1e-6, "{min} vs {}", fit.margin);

        let r = seat.rotation;
        for i in 0..3 {
            for j in 0..3 {
                let d = dot3(r[i], r[j]);
                let want = if i == j { 1.0 } else { 0.0 };
                assert!((d - want).abs() < 1e-9, "rows {i},{j}: {d}");
            }
        }
        let det = dot3(r[0], cross3(r[1], r[2]));
        assert!((det - 1.0).abs() < 1e-9, "det {det}");

        let (ua, va, _) = face_frame(&a.faces[0]);
        let (ub, vb, _) = face_frame(&b.faces[0]);
        let a_pts: Vec<[f64; 3]> = centres(&a)
            .iter()
            .map(|x| add3(scale3(ua, x[0]), scale3(va, x[1])))
            .collect();
        for x in centres(&b) {
            let p = add3(scale3(ub, x[0]), scale3(vb, x[1]));
            let q: [f64; 3] = std::array::from_fn(|i| dot3(r[i], p) + seat.translation[i]);
            let nearest = a_pts
                .iter()
                .map(|t| norm3(sub3(*t, q)))
                .fold(f64::INFINITY, f64::min);
            assert!(nearest < 0.05, "B hole {x:?} -> {q:?} misses by {nearest}");
            assert!(q[2].abs() < 0.05, "off A's face plane: {q:?}");
        }
    }

    #[test]
    fn seat_outlines_lie_on_a_face_plane() {
        let (a, b) = rotated_pattern();
        let fit = solve(&a, &b, 8.0).unwrap();
        let seat = fit.seat(&a, &b, 8.0);
        assert!(!seat.holes_a.is_empty() && !seat.holes_b.is_empty());
        for outline in seat.holes_a.iter().chain(seat.holes_b.iter()) {
            assert!(!outline.is_empty());
            for p in outline {
                assert!(dot3(*p, seat.normal).abs() < 1e-9, "{p:?}");
            }
        }
    }

    #[test]
    fn slots_absorb_spacing_and_misses_are_negative() {
        let a = face(vec![hole(0.0, 0.0, 4.5), hole(50.0, 0.0, 4.5)]);
        // Slots 20 mm long at 45 mm spacing: the holes land inside.
        let b = face(vec![
            slot([-10.0, 0.0], [10.0, 0.0], 4.5),
            slot([35.0, 0.0], [55.0, 0.0], 4.5),
        ]);
        let fit = solve(&a, &b, 8.0).unwrap();
        assert!((fit.margin - 0.5).abs() < 1e-4, "{fit:?}");
        // Round holes 45 mm apart cannot take a 50 mm pattern.
        let b = face(vec![hole(0.0, 0.0, 4.5), hole(45.0, 0.0, 4.5)]);
        let fit = solve(&a, &b, 8.0).unwrap();
        assert!((fit.margin + 0.75).abs() < 1e-4, "{fit:?}");
    }

    #[test]
    fn too_small_holes_fail_and_no_openings_is_none() {
        let a = face(vec![hole(0.0, 0.0, 3.0)]);
        let b = face(vec![hole(0.0, 0.0, 4.5)]);
        assert!(solve(&a, &b, 8.0).unwrap().margin < 0.0);
        assert!(solve(&a, &face(vec![]), 8.0).is_none());
    }

    /// Frame (code model) and beam (an STL model file) live in different
    /// models with unrelated coordinates; `mounts` compiles, plans one
    /// `mount_features` request per model and solves the seat in Rust.
    #[test]
    fn mounts_runs_across_models_end_to_end() {
        use crate::requirements::snapshot::*;
        use crate::requirements::{
            ChunkOptions, FakeExecutor, ProjectSettings, Requirement, RequirementStatus, compile,
            evaluate, run_plan,
        };
        use serde_json::json;
        let model = |entry: &str, builder: &str, part: &str| ModelSnapshot {
            model: crate::requirements::ir::ModelRef {
                entry: entry.into(),
                builder: builder.into(),
            },
            label: None,
            build_error: None,
            built: Some(BuiltModel {
                parts: vec![PartInfo {
                    name: part.into(),
                    geometry_hash: "h".into(),
                    source: None,
                    fastener: None,
                    source_assets: vec![],
                }],
                ..Default::default()
            }),
        };
        let snap = WorkspaceSnapshot {
            models: vec![
                model("mount.py", "frame", "frame"),
                model("cad/beam.stl", "$file", "beam.stl"),
            ],
            ..Default::default()
        };
        let text =
            "@[Frame](mount.py#frame) attaches to @[beam.stl](cad/beam.stl#$file) with M8 bolts.";
        let req: Requirement = serde_json::from_value(json!({
            "ir_version": 1, "id": "attach", "name": "Frame attaches to beam", "text": text,
            "claims": [{"id": "c1", "rule": "mounts", "span": [0, text.chars().count()], "args": {
                "p1": {"part": {"model": {"entry": "mount.py", "builder": "frame"}, "part": {"name": "frame"}}},
                "p2": {"part": {"model": {"entry": "cad/beam.stl", "builder": "$file"}, "part": {"name": "beam.stl"}}},
                "size": {"token": {"text": "M8", "source": "text"}}
            }}]
        }))
        .unwrap();
        let settings = ProjectSettings::default();
        let compiled = compile(&req, &snap, &settings);
        assert!(!compiled.has_errors(), "{:?}", compiled.diagnostics);
        let plan = compiled.plan.as_ref().unwrap();
        let manifest = compiled.manifest.as_ref().unwrap();
        assert_eq!(plan.claims[0].primitive, "mount_fit");
        let printed = compiled.print.as_ref().unwrap().render();
        assert!(
            printed.contains("beam.stl mounts on frame with M8 bolts"),
            "{printed}"
        );
        assert_eq!(manifest.subjects.len(), 2, "both models are subjects");

        let face = |openings: serde_json::Value| json!({"faces": [{"label": "top", "normal": [0, 0, 1], "openings": openings}]});
        let mut exec = FakeExecutor::new(move |_, m| {
            assert_eq!(m["primitive"], "mount_features");
            let features = if m["a"][0] == "frame" {
                face(
                    json!([{"kind": "circle", "c": [0, 0], "r": 4.5}, {"kind": "circle", "c": [50, 0], "r": 4.5}]),
                )
            } else {
                // Slots, in the STL's own frame, 300 mm away and rotated 90°.
                face(
                    json!([{"kind": "slot", "p": [300, -10], "q": [300, 10], "r": 4.5},
                            {"kind": "slot", "p": [300, 35], "q": [300, 55], "r": 4.5}]),
                )
            };
            json!({"status": "ok", "value": 2.0, "features": features})
        });
        let raw = run_plan(plan, manifest, &mut exec, &ChunkOptions::default()).unwrap();
        assert_eq!(exec.requests.len(), 2, "one request per model");
        let result = evaluate(plan, manifest, &raw, &settings, "attach", 0);
        assert_eq!(
            result.body.status,
            RequirementStatus::Met,
            "{:?}",
            result.body
        );
        let worst = result.body.primitives[0].worst.as_ref().unwrap();
        assert!((worst.value.unwrap().value - 0.5).abs() < 1e-3, "{worst:?}");
    }

    #[test]
    fn deterministic() {
        let a = face(vec![
            hole(0.0, 0.0, 4.5),
            hole(20.0, 0.0, 4.5),
            hole(0.0, 20.0, 4.5),
        ]);
        let b = face(vec![
            hole(5.0, 5.0, 4.5),
            hole(25.0, 5.0, 4.5),
            hole(5.0, -15.0, 4.5),
        ]);
        let x = solve(&a, &b, 8.0).unwrap();
        let y = solve(&a, &b, 8.0).unwrap();
        assert_eq!(x, y);
        assert!((x.margin - 0.5).abs() < 1e-4, "{x:?}");
    }

    #[test]
    fn optimal_bipartite_matching_beats_greedy() {
        // Bolt 0: (0,0) r=4.6; Bolt 1: (10,0) r=4.5
        // Hole 0: (0,0) r=4.5; Hole 1: (0.2,0) r=4.8; Hole 2: (10,0) r=4.5
        // Wait: make Bolt 0 prefer Hole 0 (at (0,0)) with 0.8, while Bolt 1 is at (0.6, 0)
        // and only reaches Hole 0 (0.2) or Hole 1 (-2.0): greedy pairs Bolt 0 -> Hole 0 (0.8)
        // and forces Bolt 1 -> Hole 1 (-2.0); optimal pairs Bolt 0 -> Hole 1 (0.5) and Bolt 1 -> Hole 0 (0.2).
        let a = vec![
            Shape::of(&hole(0.0, 0.0, 4.8)),
            Shape::of(&hole(0.6, 0.0, 4.5)),
        ];
        let b = vec![
            Shape::of(&hole(0.0, 0.0, 4.8)),
            Shape::of(&hole(0.6, 0.0, 4.5)),
        ];
        // Direct pose_margin check with asymmetric b:
        let b_asym = vec![
            Shape::of(&hole(0.0, 0.0, 4.8)),
            Shape::of(&hole(5.0, 0.0, 4.5)),
        ];
        let a_asym = vec![
            Shape::of(&hole(0.0, 0.0, 4.8)),
            Shape::of(&hole(0.6, 0.0, 4.5)),
        ];
        let id = Pose {
            angle: 0.0,
            offset: [0.0, 0.0],
        };
        // With greedy: (a0, b0) = 0.8, then (a1, b1) = -1.55; optimal: (a0, b1) = 0.2? wait:
        // a0 at 0 (r=4.8), a1 at 0.6 (r=4.5)
        // b0 at 0 (r=4.8), b1 at 0.6 (r=4.5):
        // (a0, b0) -> 0.8; (a1, b0) -> 0.5; (a0, b1) -> 0.5; (a1, b1) -> 0.5
        // Make b1 at 10.0 (r=4.5), a1 at 10.0 (r=4.5):
        // Make a0 at 0.0 (r=5.0), a1 at 0.6 (r=4.5)
        //      b0 at 0.0 (r=5.0), b1 at -0.6 (r=4.5)
        // (a0, b0)=1.0, (a0, b1)=0.45, (a1, b0)=0.45, (a1, b1)=-0.1!
        let a_trap = vec![
            Shape::of(&hole(0.0, 0.0, 5.0)),
            Shape::of(&hole(0.6, 0.0, 4.5)),
        ];
        let b_trap = vec![
            Shape::of(&hole(0.0, 0.0, 5.0)),
            Shape::of(&hole(-0.6, 0.0, 4.5)),
        ];
        let m = pose_margin(&a_trap, &b_trap, &id, 4.0);
        // Note b_trap is mirrored in y (y=0 unchanged). Greedy picks (a0, b0)=1.0, leaving (a1, b1)=-0.1.
        // Optimal bottleneck picks (a0, b1)=0.45 and (a1, b0)=0.45 => 0.45!
        assert!((m - 0.45).abs() < 1e-9, "{m}");
        let _ = (a, b, a_asym, b_asym);
    }

    #[test]
    fn polygon_opening_supports_arbitrary_shapes() {
        // 10x10 square pocket (inscribed circle radius = 5.0 -> M8 bolt clearance 1.0 mm)
        let sq = Opening::Polygon {
            pts: vec![[-5.0, -5.0], [5.0, -5.0], [5.0, 5.0], [-5.0, 5.0]],
        };
        let a = face(vec![sq.clone()]);
        let b = face(vec![hole(0.0, 0.0, 4.5)]);
        let fit = solve(&a, &b, 8.0).unwrap();
        assert!((fit.margin - 0.5).abs() < 1e-2, "{fit:?}");
    }

    #[test]
    fn interference_check_rejects_colliding_face_and_picks_clear_face() {
        // L-bracket A: flange on z in [0, 5], vertical wall on x in [20, 30], z in [5, 40].
        // Top face (z=5, n=+z) has holes at (0,0), (10,0) -> seating beam B on z=5 puts B in z>5, colliding with wall!
        // Bottom face (z=0, n=-z) has the same holes -> seating beam B on z=0 puts B in z<0, clear!
        let a = MountFeatures {
            faces: vec![
                MountFace {
                    normal: [0.0, 0.0, 1.0],
                    u: Some([1.0, 0.0, 0.0]),
                    origin: [0.0, 0.0, 5.0],
                    label: Some("flange top".into()),
                    openings: vec![hole(0.0, 0.0, 4.6), hole(10.0, 0.0, 4.6)],
                },
                MountFace {
                    normal: [0.0, 0.0, -1.0],
                    u: Some([1.0, 0.0, 0.0]),
                    origin: [0.0, 0.0, 0.0],
                    label: Some("flange bottom".into()),
                    openings: vec![hole(0.0, 0.0, 4.5), hole(10.0, 0.0, 4.5)],
                },
            ],
            boxes: vec![
                PartBox {
                    min: [-10.0, -10.0, 0.0],
                    max: [30.0, 10.0, 5.0],
                },
                PartBox {
                    min: [20.0, -10.0, 5.0],
                    max: [30.0, 10.0, 40.0],
                },
            ],
        };
        // Beam B: 50 mm long along x, 10 mm thick along z.
        let b = MountFeatures {
            faces: vec![MountFace {
                normal: [0.0, 0.0, 1.0],
                u: Some([1.0, 0.0, 0.0]),
                origin: [0.0, 0.0, 10.0],
                label: Some("beam top".into()),
                openings: vec![hole(0.0, 0.0, 4.5), hole(10.0, 0.0, 4.5)],
            }],
            boxes: vec![PartBox {
                min: [-10.0, -5.0, 0.0],
                max: [40.0, 5.0, 10.0],
            }],
        };
        let fit = solve(&a, &b, 8.0).unwrap();
        assert_eq!(
            fit.face_a, 1,
            "should pick flange bottom (clear), not flange top (collides with wall): {fit:?}"
        );
        assert!(!fit.interferes);
    }
}
