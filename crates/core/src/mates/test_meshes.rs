//! Closed test meshes shared by the tests of `fit`, `solve` and `measure`.
//!
//! Primitives (box, cylinder, bore, cone, sphere, torus, stadium) and
//! realistic fasteners: an ISO metric M8x1.25 screw with a chamfered tip and
//! a hex head, a matching hex nut with an internal thread and countersinks,
//! and a plain washer. All are closed, welded, outward wound and in
//! millimetres, with the axis along +z.
//!
//! The screw and nut threads are built from the ISO basic profile (60
//! degrees, crest flat P/8 at the major diameter) swept along a helix. The
//! `phase` argument turns the helix about +z: the helix through the
//! centres of the crest flats of the screw and of the root flats of the nut
//! is `z = P (theta - phase) / 2 pi` (right-hand), so a screw and a nut built
//! with the same `phase` mesh without contact. `mirror_y` gives the left-hand
//! part.
use crate::mates::types::Mesh;
use glam::DVec3;
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

/// Vertex and triangle builder for ring lofts.
#[derive(Default)]
pub(crate) struct Builder {
    pub mesh: Mesh,
}

impl Builder {
    pub fn ring(&mut self, pts: Vec<DVec3>) -> Vec<u32> {
        pts.into_iter()
            .map(|p| {
                self.mesh.vertices.push(p);
                (self.mesh.vertices.len() - 1) as u32
            })
            .collect()
    }

    pub fn pole(&mut self, p: DVec3) -> Vec<u32> {
        self.ring(vec![p])
    }

    /// Connect rings (all of the same length, or single-vertex poles).
    /// Ring order must run clockwise around the material in the (radius,
    /// z) half plane, as `(dz, -dr)` is the outward normal.
    pub fn loft(&mut self, rings: &[Vec<u32>], closed: bool) {
        let m = rings.iter().map(Vec::len).max().unwrap();
        let count = if closed { rings.len() } else { rings.len() - 1 };
        for k in 0..count {
            let (r0, r1) = (&rings[k], &rings[(k + 1) % rings.len()]);
            let at = |r: &Vec<u32>, i: usize| if r.len() == 1 { r[0] } else { r[i % m] };
            for i in 0..m {
                let (a, b) = (at(r0, i), at(r0, i + 1));
                let (c, d) = (at(r1, i + 1), at(r1, i));
                for t in [[a, b, c], [a, c, d]] {
                    if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                        self.mesh.triangles.push(t);
                    }
                }
            }
        }
    }

    pub fn circle(&mut self, m: usize, r: f64, z: f64) -> Vec<u32> {
        let pts = (0..m)
            .map(|i| {
                let a = TAU * i as f64 / m as f64;
                DVec3::new(r * a.cos(), r * a.sin(), z)
            })
            .collect();
        self.ring(pts)
    }
}

pub(crate) fn cylinder(m: usize, r: f64, h: f64) -> Mesh {
    let mut b = Builder::default();
    let p0 = b.pole(DVec3::ZERO);
    let r0 = b.circle(m, r, 0.0);
    let r1 = b.circle(m, r, h);
    let p1 = b.pole(DVec3::new(0.0, 0.0, h));
    b.loft(&[p0, r0, r1, p1], false);
    b.mesh
}

/// Hollow cylinder: a bore (inward normals) inside an outer wall.
pub(crate) fn tube(m: usize, r_in: f64, r_out: f64, h: f64) -> Mesh {
    let mut b = Builder::default();
    let rings = [(r_in, 0.0), (r_out, 0.0), (r_out, h), (r_in, h)].map(|(r, z)| b.circle(m, r, z));
    b.loft(&rings, true);
    b.mesh
}

pub(crate) fn cone(m: usize, r: f64, h: f64) -> Mesh {
    let mut b = Builder::default();
    let p0 = b.pole(DVec3::ZERO);
    let r0 = b.circle(m, r, 0.0);
    let p1 = b.pole(DVec3::new(0.0, 0.0, h));
    b.loft(&[p0, r0, p1], false);
    b.mesh
}

pub(crate) fn sphere(m: usize, r: f64) -> Mesh {
    let mut b = Builder::default();
    let rings_n = m / 2;
    let mut rings = vec![b.pole(DVec3::new(0.0, 0.0, -r))];
    for k in 1..rings_n {
        let lat = -PI / 2.0 + PI * k as f64 / rings_n as f64;
        rings.push(b.circle(m, r * lat.cos(), r * lat.sin()));
    }
    rings.push(b.pole(DVec3::new(0.0, 0.0, r)));
    b.loft(&rings, false);
    b.mesh
}

pub(crate) fn torus(m: usize, major: f64, minor: f64) -> Mesh {
    let mut b = Builder::default();
    let rings: Vec<_> = (0..m)
        .map(|k| {
            let a = TAU * k as f64 / m as f64;
            b.circle(m, major + minor * a.cos(), minor * a.sin())
        })
        .collect();
    b.loft(&rings, true);
    b.mesh
}

pub(crate) fn cuboid(sx: f64, sy: f64, sz: f64) -> Mesh {
    let mut b = Builder::default();
    let h = DVec3::new(sx, sy, sz) / 2.0;
    let v: Vec<DVec3> = (0..8)
        .map(|i| {
            DVec3::new(
                if i & 1 == 0 { -h.x } else { h.x },
                if i & 2 == 0 { -h.y } else { h.y },
                if i & 4 == 0 { -h.z } else { h.z },
            )
        })
        .collect();
    let ids = b.ring(v);
    let quads = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    for q in quads {
        let [a, bb, c, d] = q.map(|i| ids[i]);
        b.mesh.triangles.push([a, bb, c]);
        b.mesh.triangles.push([a, c, d]);
    }
    b.mesh
}

/// Stadium (two flats tangent to two half-cylinders) extruded along z.
pub(crate) fn stadium(m: usize, r: f64, half: f64, h: f64) -> Mesh {
    let mut b = Builder::default();
    let arc = |cx: f64, from: f64| -> Vec<(f64, f64)> {
        (0..=m)
            .map(|k| {
                let a = from + PI * k as f64 / m as f64;
                (cx + r * a.cos(), r * a.sin())
            })
            .collect()
    };
    let mut prof = arc(half, -PI / 2.0);
    prof.extend(arc(-half, PI / 2.0));
    let ring =
        |b: &mut Builder, z: f64| b.ring(prof.iter().map(|p| DVec3::new(p.0, p.1, z)).collect());
    let p0 = b.pole(DVec3::ZERO);
    let r0 = ring(&mut b, 0.0);
    let r1 = ring(&mut b, h);
    let p1 = b.pole(DVec3::new(0.0, 0.0, h));
    b.loft(&[p0, r0, r1, p1], false);
    b.mesh
}

/// Open height-field sheet with no analytic structure.
pub(crate) fn bumpy_sheet(n: usize) -> Mesh {
    let mut b = Builder::default();
    let pts = (0..(n + 1) * (n + 1))
        .map(|k| {
            let (i, j) = ((k % (n + 1)) as f64, (k / (n + 1)) as f64);
            let (x, y) = (i * 20.0 / n as f64, j * 20.0 / n as f64);
            DVec3::new(x, y, 2.0 * (x * 0.9).sin() * (y * 0.7 + x * 0.3).cos())
        })
        .collect();
    let ids = b.ring(pts);
    for j in 0..n {
        for i in 0..n {
            let (a, bb, c, d) = (
                ids[j * (n + 1) + i],
                ids[j * (n + 1) + i + 1],
                ids[(j + 1) * (n + 1) + i + 1],
                ids[(j + 1) * (n + 1) + i],
            );
            b.mesh.triangles.push([a, bb, c]);
            b.mesh.triangles.push([a, c, d]);
        }
    }
    b.mesh
}

// -- rigid and mirror helpers --------------------------------------------------

/// Mirror in the xz plane (right-hand becomes left-hand); winding is
/// swapped so normals still point outward.
pub(crate) fn mirror_y(m: &Mesh) -> Mesh {
    Mesh {
        vertices: m
            .vertices
            .iter()
            .map(|v| DVec3::new(v.x, -v.y, v.z))
            .collect(),
        triangles: m.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect(),
    }
}

pub(crate) fn rotate_z(m: &Mesh, angle: f64) -> Mesh {
    let q = glam::DQuat::from_rotation_z(angle);
    Mesh {
        vertices: m.vertices.iter().map(|v| q * *v).collect(),
        triangles: m.triangles.clone(),
    }
}

// -- threads -------------------------------------------------------------------

/// Welds points by exact coordinates.
#[derive(Default)]
pub(crate) struct Weld {
    pub verts: Vec<DVec3>,
    map: HashMap<[u64; 3], u32>,
}

impl Weld {
    pub fn id(&mut self, p: DVec3) -> u32 {
        let key = p.to_array().map(|c| if c == 0.0 { 0 } else { c.to_bits() });
        *self.map.entry(key).or_insert_with(|| {
            self.verts.push(p);
            (self.verts.len() - 1) as u32
        })
    }
}

fn clip_plane(poly: &[DVec3], zc: f64, keep_above: bool) -> Vec<DVec3> {
    let inside = |p: DVec3| if keep_above { p.z >= zc } else { p.z <= zc };
    let key = |p: DVec3| p.to_array().map(f64::to_bits);
    let mut out = Vec::new();
    for k in 0..poly.len() {
        let (p, q) = (poly[k], poly[(k + 1) % poly.len()]);
        if inside(p) {
            out.push(p);
        }
        if inside(p) != inside(q) {
            let (lo, hi) = if key(p) < key(q) { (p, q) } else { (q, p) };
            let mut x = lo + (hi - lo) * ((zc - lo.z) / (hi.z - lo.z));
            x.z = zc;
            out.push(x);
        }
    }
    out
}

/// A thread surface swept along a right-hand helix about +z, clipped to
/// `z0 <= z <= z1`.
///
/// `profile` holds `(u / pitch, radius)` knots over one period, from `(0,
/// r)` to `(1, r)`; the vertices sit on a (theta, u) grid with `m` rows per
/// turn so facets are well shaped. The helix through `u = 0` is
/// `z = pitch (theta - phase) / 2 pi`. `clamp` moves every vertex after
/// clipping (chamfers, countersinks: a vertex pushed onto the cone makes
/// the triangles with all corners on it lie on the cone). Normals point away
/// from the axis, or towards it when `inward`. Returns the welded
/// vertices, the triangles and the two boundary loops at `z0` and `z1`,
/// counter-clockwise by angle.
#[allow(clippy::too_many_arguments)]
pub(crate) fn thread_ribbon(
    m: usize,
    pitch: f64,
    profile: &[(f64, f64)],
    phase: f64,
    (z0, z1): (f64, f64),
    inward: bool,
    clamp: &dyn Fn(DVec3) -> DVec3,
) -> (Weld, Vec<[u32; 3]>, Vec<u32>, Vec<u32>) {
    let cols = profile.len() - 1;
    let pos = |a: i64, c: usize| {
        let (a, c) = if c == cols { (a + m as i64, 0) } else { (a, c) };
        let th = TAU * a as f64 / m as f64 + phase;
        let (t, r) = profile[c];
        DVec3::new(
            r * th.cos(),
            r * th.sin(),
            pitch * (t + a as f64 / m as f64),
        )
    };
    let a_lo = -(m as i64) - 1;
    let a_hi = ((z1 + pitch) / pitch * m as f64).ceil() as i64 + 1;
    let mut w = Weld::default();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for a in a_lo..a_hi {
        for c in 0..cols {
            let (p00, p10, p11, p01) = (pos(a, c), pos(a + 1, c), pos(a + 1, c + 1), pos(a, c + 1));
            for mut t in [[p00, p10, p11], [p00, p11, p01]] {
                if inward {
                    t.swap(1, 2);
                }
                if t.iter().all(|p| p.z < z0) || t.iter().all(|p| p.z > z1) {
                    continue;
                }
                let poly = clip_plane(&clip_plane(&t, z0, true), z1, false);
                let poly: Vec<DVec3> = poly.into_iter().map(clamp).collect();
                for k in 1..poly.len().saturating_sub(1) {
                    let ids = [w.id(poly[0]), w.id(poly[k]), w.id(poly[k + 1])];
                    if ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2] {
                        tris.push(ids);
                    }
                }
            }
        }
    }
    let loop_at = |w: &Weld, z: f64| {
        let mut ids: Vec<u32> = (0..w.verts.len() as u32)
            .filter(|&i| w.verts[i as usize].z == z)
            .collect();
        ids.sort_by(|&a, &b| {
            let ang = |i: u32| w.verts[i as usize].y.atan2(w.verts[i as usize].x);
            ang(a).total_cmp(&ang(b))
        });
        ids
    };
    let (l0, l1) = (loop_at(&w, z0), loop_at(&w, z1));
    (w, tris, l0, l1)
}

/// Fill a planar annulus between two star-shaped loops sorted by angle.
pub(crate) fn annulus(
    tris: &mut Vec<[u32; 3]>,
    verts: &[DVec3],
    inner: &[u32],
    outer: &[u32],
    up: bool,
) {
    let ang = |i: u32| verts[i as usize].y.atan2(verts[i as usize].x);
    let (ni, no) = (inner.len(), outer.len());
    let ai = |k: usize| ang(inner[k % ni]) + TAU * (k / ni) as f64;
    let bo = |k: usize| ang(outer[k % no]) + TAU * (k / no) as f64;
    let (mut a, mut b) = (0usize, 0usize);
    while a < ni || b < no {
        let adv_inner = b >= no || (a < ni && ai(a + 1) <= bo(b + 1));
        let mut t = if adv_inner {
            [inner[a % ni], outer[b % no], inner[(a + 1) % ni]]
        } else {
            [outer[b % no], outer[(b + 1) % no], inner[a % ni]]
        };
        if !up {
            t.swap(1, 2);
        }
        tris.push(t);
        if adv_inner {
            a += 1;
        } else {
            b += 1;
        }
    }
}

pub(crate) fn hex_radius(theta: f64, apothem: f64) -> f64 {
    let t = theta.rem_euclid(PI / 3.0);
    apothem / (t - PI / 6.0).cos()
}

/// Hexagon corners-first points at height `z`, `mh` of them (multiple of 6),
/// sorted counter-clockwise by atan2 angle when `sorted`.
fn hex_points(mh: usize, apothem: f64, z: f64, sorted: bool) -> Vec<DVec3> {
    let mut pts: Vec<DVec3> = (0..mh)
        .map(|i| {
            let a = TAU * i as f64 / mh as f64;
            let r = hex_radius(a, apothem);
            DVec3::new(r * a.cos(), r * a.sin(), z)
        })
        .collect();
    if sorted {
        pts.sort_by(|a, b| a.y.atan2(a.x).total_cmp(&b.y.atan2(b.x)));
    }
    pts
}

/// Hex prism side walls between two sorted hex rings (outward normals).
fn hex_walls(tris: &mut Vec<[u32; 3]>, lo: &[u32], hi: &[u32]) {
    let n = lo.len();
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([lo[i], lo[j], hi[j]]);
        tris.push([lo[i], hi[j], hi[i]]);
    }
}

/// Sawtooth thread (about 112 degrees included angle, no flats) of
/// `turns` turns with end caps, major and minor radius as given.
pub(crate) fn screw(m: usize, turns: usize, pitch: f64, minor: f64, major: f64) -> Mesh {
    let z = (0.0123, 0.0123 + turns as f64 * pitch);
    let profile = [(0.0, minor), (0.5, major), (1.0, minor)];
    let (mut w, mut tris, l0, l1) = thread_ribbon(m, pitch, &profile, 0.0, z, false, &|p| p);
    for (lp, zc, up) in [(l0, z.0, false), (l1, z.1, true)] {
        let c = w.id(DVec3::new(0.0, 0.0, zc));
        for k in 0..lp.len() {
            let (a, b) = (lp[k], lp[(k + 1) % lp.len()]);
            tris.push(if up { [c, a, b] } else { [c, b, a] });
        }
    }
    Mesh {
        vertices: w.verts,
        triangles: tris,
    }
}

/// Hex nut with a sawtooth threaded bore (`Some((pitch, minor, major))`,
/// `turns` long) or a plain bore of radius `bore` (`None`).
pub(crate) fn hex_nut(m: usize, turns: usize, thread: Option<(f64, f64, f64)>, bore: f64) -> Mesh {
    let apothem = 6.5;
    let mh = 24usize;
    let Some((pitch, minor, major)) = thread else {
        let mut b = Builder::default();
        let h = 5.0;
        let bore_lo = b.circle(mh, bore, 0.0);
        let hex_lo = b.ring(hex_points(mh, apothem, 0.0, false));
        let hex_hi = b.ring(hex_points(mh, apothem, h, false));
        let bore_hi = b.circle(mh, bore, h);
        b.loft(&[bore_lo, hex_lo, hex_hi, bore_hi], true);
        return b.mesh;
    };
    let z = (0.0123, 0.0123 + turns as f64 * pitch);
    let profile = [(0.0, minor), (0.5, major), (1.0, minor)];
    let (mut w, mut tris, l0, l1) = thread_ribbon(m, pitch, &profile, 0.0, z, true, &|p| p);
    let hex_lo: Vec<u32> = hex_points(mh, apothem, z.0, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    let hex_hi: Vec<u32> = hex_points(mh, apothem, z.1, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    hex_walls(&mut tris, &hex_lo, &hex_hi);
    let verts = w.verts.clone();
    annulus(&mut tris, &verts, &l0, &hex_lo, false);
    annulus(&mut tris, &verts, &l1, &hex_hi, true);
    Mesh {
        vertices: w.verts,
        triangles: tris,
    }
}

// -- ISO metric M8x1.25 --------------------------------------------------------

pub(crate) const M8_PITCH: f64 = 1.25;
pub(crate) const M8_MAJOR_R: f64 = 4.0;
/// Minor radius of the external thread (d3 = 6.466).
pub(crate) const M8_SCREW_MINOR_R: f64 = 3.2332;
/// Radial clearance of the nut's thread over the screw's.
pub(crate) const M8_CLEARANCE: f64 = 0.05;
/// Minor radius of the nut's thread (d1 = 6.647).
pub(crate) const M8_NUT_MINOR_R: f64 = 3.3235;
pub(crate) const M8_SCREW_LENGTH: f64 = 20.0;
pub(crate) const M8_HEAD_HEIGHT: f64 = 5.3;
pub(crate) const M8_NUT_HEIGHT: f64 = 6.8;
/// Tip face radius; the 45 degree chamfer cone runs from it to the major radius.
pub(crate) const M8_TIP_R: f64 = 3.0;
/// Countersink radius at each nut face (120 degrees included angle).
pub(crate) const M8_COUNTERSINK_R: f64 = 4.6;

/// ISO basic profile knots over one period: crest flat of width P/8 at the
/// major radius centred on `u = 0`, 60 degree flanks, root flat at the minor
/// radius.
fn iso_profile(pitch: f64, major: f64, minor: f64) -> Vec<(f64, f64)> {
    let crest = pitch / 8.0;
    let flank = (major - minor) * (PI / 6.0).tan();
    let root = pitch - crest - 2.0 * flank;
    let u = [
        0.0,
        crest / 2.0,
        crest / 2.0 + flank,
        crest / 2.0 + flank + root,
        pitch - crest / 2.0,
        pitch,
    ];
    let r = [major, major, minor, minor, major, major];
    (0..6).map(|i| (u[i] / pitch, r[i])).collect()
}

/// Scale a point's distance from the z axis.
fn with_radius(p: DVec3, r: f64) -> DVec3 {
    let cur = p.x.hypot(p.y);
    if cur < 1e-12 {
        p
    } else {
        DVec3::new(p.x * r / cur, p.y * r / cur, p.z)
    }
}

/// M8x1.25 right-hand hex-head screw: threaded shank with a 45 degree
/// chamfered tip (tip face at `z = 0.0123`), hex head (13 across flats) with
/// a flat underside at `z = 0.0123 + 20`. `segments` is the number of
/// facets around the thread and the hex ring (a multiple of 6); `phase` turns
/// the thread helix about +z.
pub(crate) fn iso_screw(segments: usize, phase: f64) -> Mesh {
    let z0 = 0.0123;
    let z1 = z0 + M8_SCREW_LENGTH;
    let profile = iso_profile(M8_PITCH, M8_MAJOR_R, M8_SCREW_MINOR_R);
    let chamfer = M8_MAJOR_R - M8_TIP_R;
    let clamp = move |p: DVec3| {
        let rmax = M8_TIP_R + (p.z - z0).min(chamfer);
        if p.x.hypot(p.y) > rmax {
            with_radius(p, rmax)
        } else {
            p
        }
    };
    let (mut w, mut tris, l0, l1) =
        thread_ribbon(segments, M8_PITCH, &profile, phase, (z0, z1), false, &clamp);
    // Tip face.
    let c = w.id(DVec3::new(0.0, 0.0, z0));
    for k in 0..l0.len() {
        let (a, b) = (l0[k], l0[(k + 1) % l0.len()]);
        tris.push([c, b, a]);
    }
    // Head: underside annulus, hex walls, top face.
    let apothem = 6.5;
    let hex_lo: Vec<u32> = hex_points(segments, apothem, z1, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    let hex_hi: Vec<u32> = hex_points(segments, apothem, z1 + M8_HEAD_HEIGHT, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    let verts = w.verts.clone();
    annulus(&mut tris, &verts, &l1, &hex_lo, false);
    hex_walls(&mut tris, &hex_lo, &hex_hi);
    let top = w.id(DVec3::new(0.0, 0.0, z1 + M8_HEAD_HEIGHT));
    for k in 0..hex_hi.len() {
        tris.push([top, hex_hi[k], hex_hi[(k + 1) % hex_hi.len()]]);
    }
    Mesh {
        vertices: w.verts,
        triangles: tris,
    }
}

/// M8 right-hand hex nut matching [`iso_screw`]: internal thread with a
/// 0.05 mm radial clearance, a 120 degree countersink on both faces, 13
/// across flats, from `z = 0.0123` to `z = 0.0123 + 6.8`. Built with the
/// same `phase` as the screw it meshes with.
pub(crate) fn iso_nut(segments: usize, phase: f64) -> Mesh {
    let z0 = 0.0123;
    let z1 = z0 + M8_NUT_HEIGHT;
    let major = M8_MAJOR_R + M8_CLEARANCE;
    let profile = iso_profile(M8_PITCH, major, M8_NUT_MINOR_R);
    let cot = 1.0 / (PI / 6.0).tan();
    let clamp = move |p: DVec3| {
        let depth = (p.z - z0).min(z1 - p.z);
        let rmin = M8_COUNTERSINK_R - depth * cot;
        if p.x.hypot(p.y) < rmin {
            with_radius(p, rmin)
        } else {
            p
        }
    };
    let (mut w, mut tris, l0, l1) =
        thread_ribbon(segments, M8_PITCH, &profile, phase, (z0, z1), true, &clamp);
    let apothem = 6.5;
    let hex_lo: Vec<u32> = hex_points(segments, apothem, z0, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    let hex_hi: Vec<u32> = hex_points(segments, apothem, z1, true)
        .into_iter()
        .map(|p| w.id(p))
        .collect();
    hex_walls(&mut tris, &hex_lo, &hex_hi);
    let verts = w.verts.clone();
    annulus(&mut tris, &verts, &l0, &hex_lo, false);
    annulus(&mut tris, &verts, &l1, &hex_hi, true);
    Mesh {
        vertices: w.verts,
        triangles: tris,
    }
}

/// Plain washer for M8: ID 8.4, OD 16, thickness 1.6.
pub(crate) fn washer(segments: usize) -> Mesh {
    tube(segments, 4.2, 8.0, 1.6)
}
