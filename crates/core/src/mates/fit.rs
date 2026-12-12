//! Fit analytic surfaces (plane, sphere, cylinder, cone, torus, thread) to a
//! triangle mesh.
//!
//! Pipeline:
//! 1. Orient every triangle consistently (edge-walk), then make each
//!    connected component outward by its signed volume. Inconsistent or
//!    flipped winding therefore gives the same normals.
//! 2. Split the mesh at real creases (dihedral angle above
//!    [`FitOptions::crease_angle`]). Smooth curved regions stay in one patch,
//!    so a 12-segment cylinder is one patch although its facets differ by 30
//!    degrees.
//! 3. Fit each patch. Axial surfaces use the linear line complex of the
//!    facet normal lines (Pottmann and Randrup 1998): the normal lines of a
//!    surface of revolution meet its axis, those of a helical surface lie in
//!    a linear complex, whose smallest-eigenvalue solution of a 3x3 Schur
//!    complement gives the axis and the pitch. Given the axis the profile
//!    (radius against axial position) is fitted by least squares as a line
//!    (cylinder, cone) or a circle (torus). Planes and spheres are fitted
//!    directly. The simplest kind within tolerance wins, unless a more
//!    complex kind fits several times better.
//! 4. A patch that fits no single surface is not simply merged: the crease
//!    test cannot separate surfaces that meet at a shallow angle (the flank
//!    of a 60 degree ISO thread is 30 degrees from a flat end face; a 120
//!    degree countersink is 30 degrees from the nut face), and the line
//!    complex cannot either, since flat faces and cones are consistent with
//!    a nearly axial screw motion. So the patch is taken apart in this order:
//!    - Exactly planar facet sets (chains within 0.1 degree that fit a
//!      plane) are peeled off, as `stl_model.rs` does for coplanar facets,
//!      and the rest is re-segmented.
//!    - What is left is searched for a dominant thread axis from the line
//!      complex. About that axis, facets whose corners are collinear in the
//!      axial-radial half plane lie on cones and cylinders; seeds are spread
//!      over them deterministically and grown (chamfers, countersinks,
//!      runouts, which must go all the way round the axis).
//!    - Without a thread axis the search is seeded region growing (Schnabel
//!      et al. 2007) with a fixed LCG.
//!    - The remainder of a thread patch is one helical flank set.
//! 5. A thread is helical flanks around one axis. Flank sets sharing an axis
//!    merge into one thread `Cylinder`, absorbing adjacent coaxial crest and
//!    root strips. Its radii are the 5th and 95th percentile of the vertex
//!    radii; `rms_error` is the distance from that radial band. Lead, hand
//!    and phase come from the vertices at the major radius (see
//!    [`Thread`](super::types::Thread)): a vertex at angle `theta` (right-hand
//!    about the canonical axis, measured from a reference direction) and
//!    height `z` on a helix of lead `L` and hand `h` has `2 pi z / L - h
//!    theta` constant modulo `2 pi`, so hand and lead are the pair that
//!    maximise the concentration of that quantity, and its circular mean is
//!    the crossing of the reference half-plane. The reference is the radial
//!    direction of the lowest-index vertex at the major radius, so it moves
//!    with the mesh. Adjacent regions of the same surface are merged, and
//!    small curved fragments next to a thread that are not coaxial with it
//!    are dropped.
//!
//! Tolerances scale with the mesh diameter (the farthest pair of vertices),
//! which, unlike a bounding box, does not change when the mesh is rotated.
//! Everything is deterministic and near-linear in the triangle count.
// Index loops mirror the matrix formulas; the negated float comparisons are
// deliberate so that NaN fails them.
#![allow(
    clippy::needless_range_loop,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if
)]
use super::types::{Feature, Hand, Mesh, Side, Surface, Thread, ThreadPhase};
use glam::DVec3;
use nalgebra::{Matrix3, Matrix4, SMatrix, SVector, Vector3, Vector4};

/// Tolerances. Lengths are relative to the mesh bounding-box diagonal so the
/// default suits any model scale.
#[derive(Clone, Debug)]
pub struct FitOptions {
    /// Largest accepted RMS distance of region vertices from the surface,
    /// as a fraction of the bounding-box diagonal.
    pub relative_tolerance: f64,
    /// Dihedral angle (radians) above which adjacent facets are separated.
    pub crease_angle: f64,
    /// Largest angle (radians) between a facet normal and the surface
    /// normal for the facet to count as agreeing.
    pub normal_angle: f64,
    /// Fraction of 12 angular sectors around the axis that a thread flank
    /// must cover.
    pub thread_wrap: f64,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            relative_tolerance: 0.002,
            crease_angle: 40f64.to_radians(),
            normal_angle: 35f64.to_radians(),
            thread_wrap: 0.9,
        }
    }
}

/// Fit features to `mesh`. Regions that fit no analytic surface are omitted.
pub fn fit_features(mesh: &Mesh, options: &FitOptions) -> Vec<Feature> {
    let Some(ctx) = Ctx::new(mesh, options) else {
        return Vec::new();
    };
    let mut scratch = Scratch {
        stamp: vec![0; mesh.triangles.len()],
        cur: 0,
        pool: vec![false; mesh.triangles.len()],
    };
    let mut regions = Vec::new();
    for patch in ctx.segment() {
        ctx.process_patch(&mut scratch, patch, &mut regions);
    }
    ctx.merge_threads(&mut regions);
    ctx.merge_adjacent(&mut regions);
    ctx.drop_thread_fragments(&mut regions);
    ctx.finish(regions)
}

// ---------------------------------------------------------------------------
// Small math helpers

fn unit(v: DVec3) -> Option<DVec3> {
    let l = v.length();
    (l > 1e-300 && l.is_finite()).then(|| v / l)
}

fn arr(v: [f64; 3]) -> DVec3 {
    DVec3::from_array(v)
}

fn sign(side: Side) -> f64 {
    match side {
        Side::Outward => 1.0,
        Side::Inward => -1.0,
    }
}

/// Eigen-decomposition of a symmetric 3x3 matrix, ascending eigenvalues.
fn sym_eigen(m: [[f64; 3]; 3]) -> ([f64; 3], [DVec3; 3]) {
    let mat = Matrix3::new(
        m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2],
    );
    let e = mat.symmetric_eigen();
    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&a, &b| e.eigenvalues[a].total_cmp(&e.eigenvalues[b]));
    let vals = idx.map(|k| e.eigenvalues[k]);
    let vecs = idx.map(|k| {
        let c = e.eigenvectors.column(k);
        DVec3::new(c[0], c[1], c[2])
    });
    (vals, vecs)
}

fn outer_add(m: &mut [[f64; 3]; 3], a: DVec3, b: DVec3, w: f64) {
    let a = a.to_array();
    let b = b.to_array();
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] += w * a[i] * b[j];
        }
    }
}

fn mat_vec(m: &[[f64; 3]; 3], v: DVec3) -> DVec3 {
    DVec3::new(
        m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z,
        m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z,
        m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z,
    )
}

/// First component above 1e-6 positive.
fn canon_axis(a: DVec3) -> DVec3 {
    for c in a.to_array() {
        if c.abs() > 1e-3 {
            return if c < 0.0 { -a } else { a };
        }
    }
    a
}

/// Point of the line through `p` along unit `a` that is closest to the origin.
fn axis_origin(p: DVec3, a: DVec3) -> DVec3 {
    p - a * p.dot(a)
}

/// Algebraic then geometric least-squares sphere.
fn fit_sphere(pts: &[DVec3]) -> Option<(DVec3, f64)> {
    if pts.len() < 4 {
        return None;
    }
    let mu = pts.iter().copied().sum::<DVec3>() / pts.len() as f64;
    let mut ata = Matrix4::<f64>::zeros();
    let mut atb = Vector4::<f64>::zeros();
    for p in pts {
        let q = *p - mu;
        let row = Vector4::new(2.0 * q.x, 2.0 * q.y, 2.0 * q.z, 1.0);
        ata += row * row.transpose();
        atb += row * q.length_squared();
    }
    let x = ata.lu().solve(&atb)?;
    let c = DVec3::new(x[0], x[1], x[2]);
    let r2 = x[3] + c.length_squared();
    if !(r2 > 0.0) || !r2.is_finite() {
        return None;
    }
    let mut center = mu + c;
    let mut r = r2.sqrt();
    for _ in 0..6 {
        let mut jtj = Matrix4::<f64>::zeros();
        let mut jtf = Vector4::<f64>::zeros();
        for p in pts {
            let d = *p - center;
            let l = d.length();
            if l < 1e-300 {
                continue;
            }
            let u = d / l;
            let j = Vector4::new(-u.x, -u.y, -u.z, -1.0);
            jtj += j * j.transpose();
            jtf += j * (l - r);
        }
        let Some(step) = jtj.lu().solve(&(-jtf)) else {
            break;
        };
        center += DVec3::new(step[0], step[1], step[2]);
        r += step[3];
        if step.norm() < 1e-12 * (1.0 + r.abs()) {
            break;
        }
    }
    (r > 0.0 && r.is_finite() && center.is_finite()).then_some((center, r))
}

/// Algebraic then geometric least-squares circle in the plane; returns
/// `(x, y, radius)`.
fn fit_circle(pts: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f64;
    let (mx, my) = pts
        .iter()
        .fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
    let mut ata = Matrix3::<f64>::zeros();
    let mut atb = Vector3::<f64>::zeros();
    for p in pts {
        let (x, y) = (p.0 - mx, p.1 - my);
        let row = Vector3::new(2.0 * x, 2.0 * y, 1.0);
        ata += row * row.transpose();
        atb += row * (x * x + y * y);
    }
    let s = ata.lu().solve(&atb)?;
    let r2 = s[2] + s[0] * s[0] + s[1] * s[1];
    if !(r2 > 0.0) || !r2.is_finite() {
        return None;
    }
    let (mut cx, mut cy, mut r) = (mx + s[0], my + s[1], r2.sqrt());
    for _ in 0..6 {
        let mut jtj = Matrix3::<f64>::zeros();
        let mut jtf = Vector3::<f64>::zeros();
        for p in pts {
            let (dx, dy) = (p.0 - cx, p.1 - cy);
            let l = (dx * dx + dy * dy).sqrt();
            if l < 1e-300 {
                continue;
            }
            let j = Vector3::new(-dx / l, -dy / l, -1.0);
            jtj += j * j.transpose();
            jtf += j * (l - r);
        }
        let Some(step) = jtj.lu().solve(&(-jtf)) else {
            break;
        };
        cx += step[0];
        cy += step[1];
        r += step[2];
        if step.norm() < 1e-12 * (1.0 + r.abs()) {
            break;
        }
    }
    (r > 0.0 && r.is_finite()).then_some((cx, cy, r))
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

// ---------------------------------------------------------------------------
// Axis frame and surface model queries

#[derive(Clone, Copy, Debug)]
struct Axis {
    origin: DVec3,
    dir: DVec3,
}

impl Axis {
    fn z(&self, p: DVec3) -> f64 {
        (p - self.origin).dot(self.dir)
    }

    fn rad(&self, p: DVec3) -> f64 {
        let d = p - self.origin;
        (d - self.dir * d.dot(self.dir)).length()
    }
}

/// Surface normal at `p` pointing away from the material (respecting side).
fn model_normal(s: &Surface, p: DVec3) -> Option<DVec3> {
    match s {
        Surface::Plane { normal, .. } => Some(arr(*normal)),
        Surface::Cylinder {
            axis_point,
            axis,
            side,
            ..
        } => {
            let a = arr(*axis);
            let d = p - arr(*axis_point);
            unit(d - a * d.dot(a)).map(|r| r * sign(*side))
        }
        Surface::Cone {
            apex,
            axis,
            half_angle,
            side,
        } => {
            let a = arr(*axis);
            let d = p - arr(*apex);
            let r = unit(d - a * d.dot(a))?;
            Some((r * half_angle.cos() - a * half_angle.sin()) * sign(*side))
        }
        Surface::Sphere { center, side, .. } => unit(p - arr(*center)).map(|n| n * sign(*side)),
        Surface::Torus {
            center,
            axis,
            major_radius,
            side,
            ..
        } => {
            let a = arr(*axis);
            let d = p - arr(*center);
            let r = unit(d - a * d.dot(a))?;
            let ring = arr(*center) + r * *major_radius;
            unit(p - ring).map(|n| n * sign(*side))
        }
    }
}

fn model_dist(s: &Surface, p: DVec3) -> f64 {
    match s {
        Surface::Plane { point, normal } => (p - arr(*point)).dot(arr(*normal)).abs(),
        Surface::Cylinder {
            axis_point,
            axis,
            radius,
            ..
        } => {
            let ax = Axis {
                origin: arr(*axis_point),
                dir: arr(*axis),
            };
            (ax.rad(p) - radius).abs()
        }
        Surface::Cone {
            apex,
            axis,
            half_angle,
            ..
        } => {
            let ax = Axis {
                origin: arr(*apex),
                dir: arr(*axis),
            };
            (ax.rad(p) - ax.z(p) * half_angle.tan()).abs() * half_angle.cos()
        }
        Surface::Sphere { center, radius, .. } => ((p - arr(*center)).length() - radius).abs(),
        Surface::Torus {
            center,
            axis,
            major_radius,
            minor_radius,
            ..
        } => {
            let ax = Axis {
                origin: arr(*center),
                dir: arr(*axis),
            };
            let (z, r) = (ax.z(p), ax.rad(p));
            (((r - major_radius).powi(2) + z * z).sqrt() - minor_radius).abs()
        }
    }
}

fn set_side(s: &mut Surface, new: Side) {
    match s {
        Surface::Plane { .. } => {}
        Surface::Cylinder { side, .. }
        | Surface::Cone { side, .. }
        | Surface::Sphere { side, .. }
        | Surface::Torus { side, .. } => *side = new,
    }
}

fn kind_rank(s: &Surface) -> usize {
    match s {
        Surface::Plane { .. } => 0,
        Surface::Sphere { .. } => 1,
        Surface::Cylinder { .. } => 2,
        Surface::Cone { .. } => 3,
        Surface::Torus { .. } => 4,
    }
}

fn kind_name(rank: usize) -> &'static str {
    ["plane", "sphere", "cylinder", "cone", "torus"][rank]
}

// ---------------------------------------------------------------------------
// Context

#[derive(Clone, Debug)]
struct Fit {
    surface: Surface,
    rms: f64,
}

struct Region {
    tris: Vec<u32>,
    fit: Fit,
}

struct Scratch {
    stamp: Vec<u32>,
    cur: u32,
    pool: Vec<bool>,
}

/// Gathered data of a set of triangles.
struct Data {
    verts: Vec<DVec3>,
    cents: Vec<DVec3>,
    norms: Vec<DVec3>,
    w: Vec<f64>,
}

struct AxisFit {
    axis: Axis,
    pitch: f64,
    /// RMS sine of the angle between a normal line and the motion field.
    resid: f64,
    /// Fraction of the area whose normal line is more than 10 degrees off
    /// the motion field.
    bad: f64,
}

struct Ctx<'a> {
    mesh: &'a Mesh,
    opts: &'a FitOptions,
    tol: f64,
    valid: Vec<bool>,
    normals: Vec<DVec3>,
    areas: Vec<f64>,
    centroids: Vec<DVec3>,
    /// CSR adjacency over shared edges.
    adj_start: Vec<u32>,
    adj: Vec<u32>,
}

impl<'a> Ctx<'a> {
    fn new(mesh: &'a Mesh, opts: &'a FitOptions) -> Option<Self> {
        let n = mesh.triangles.len();
        let nv = mesh.vertices.len();
        if n == 0 {
            return None;
        }
        if mesh.triangles.iter().flatten().any(|&i| i as usize >= nv) {
            return None;
        }
        // Scale: the diameter (farthest pair, found by two sweeps from the
        // centre). Unlike the bounding-box diagonal it does not change when
        // the mesh is rotated, so tolerances and results move with the mesh.
        let used: Vec<DVec3> = {
            let mut ids: Vec<u32> = mesh.triangles.iter().flatten().copied().collect();
            ids.sort_unstable();
            ids.dedup();
            ids.iter().map(|&i| mesh.vertices[i as usize]).collect()
        };
        let centre = used.iter().copied().sum::<DVec3>() / used.len() as f64;
        let farthest = |from: DVec3| {
            used.iter().fold((0.0, from), |best, v| {
                let d = (*v - from).length();
                if d > best.0 { (d, *v) } else { best }
            })
        };
        let (_, a) = farthest(centre);
        let (diag, _) = farthest(a);
        if !(diag > 0.0) || !diag.is_finite() || nv == 0 {
            return None;
        }
        let tol = diag * opts.relative_tolerance;
        let mut valid = vec![false; n];
        let mut raw = vec![DVec3::ZERO; n];
        let mut areas = vec![0.0; n];
        let mut centroids = vec![DVec3::ZERO; n];
        for t in 0..n {
            let c = mesh.cross(t);
            let len = c.length();
            let area = len / 2.0;
            if area > 1e-12 * diag * diag && c.is_finite() {
                valid[t] = true;
                raw[t] = c / len;
                areas[t] = area;
            }
            let [a, b, cc] = mesh.corners(t);
            centroids[t] = (a + b + cc) / 3.0;
        }

        // Edge records: (edge key, triangle, traversed ascending).
        let mut edges: Vec<(u64, u32, bool)> = Vec::with_capacity(n * 3);
        for t in 0..n {
            if !valid[t] {
                continue;
            }
            let tri = mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let key = (u64::from(a.min(b)) << 32) | u64::from(a.max(b));
                edges.push((key, t as u32, a < b));
            }
        }
        edges.sort_unstable();
        // Links: (from, to, rel) with rel 1 = same direction, 0 = opposite,
        // 2 = non-manifold (no orientation constraint).
        let mut links: Vec<(u32, u32, u8)> = Vec::with_capacity(edges.len());
        // Triangles with a boundary or non-manifold edge: their component
        // is not a closed solid.
        let mut irregular = vec![false; n];
        let mut i = 0;
        while i < edges.len() {
            let mut j = i;
            while j < edges.len() && edges[j].0 == edges[i].0 {
                j += 1;
            }
            let group = &edges[i..j];
            if group.len() != 2 {
                for e in group {
                    irregular[e.1 as usize] = true;
                }
            }
            if group.len() == 2 {
                let rel = u8::from(group[0].2 == group[1].2);
                links.push((group[0].1, group[1].1, rel));
                links.push((group[1].1, group[0].1, rel));
            } else if group.len() > 2 && group.len() <= 8 {
                for a in group {
                    for b in group {
                        if a.1 != b.1 {
                            links.push((a.1, b.1, 2));
                        }
                    }
                }
            }
            i = j;
        }
        links.sort_unstable();
        links.dedup();
        let mut adj_start = vec![0u32; n + 1];
        for l in &links {
            adj_start[l.0 as usize + 1] += 1;
        }
        for t in 0..n {
            adj_start[t + 1] += adj_start[t];
        }
        let adj: Vec<u32> = links.iter().map(|l| l.1).collect();

        // Consistent orientation by edge walking.
        let mut flip = vec![false; n];
        let mut seen = vec![false; n];
        let center = centre;
        let mut queue: Vec<u32> = Vec::new();
        for s in 0..n {
            if !valid[s] || seen[s] {
                continue;
            }
            queue.clear();
            queue.push(s as u32);
            seen[s] = true;
            let mut head = 0;
            while head < queue.len() {
                let t = queue[head] as usize;
                head += 1;
                for k in adj_start[t] as usize..adj_start[t + 1] as usize {
                    let (u, rel) = (links[k].1 as usize, links[k].2);
                    if rel == 2 || seen[u] {
                        continue;
                    }
                    flip[u] = flip[t] ^ (rel == 1);
                    seen[u] = true;
                    queue.push(u as u32);
                }
            }
            if queue.iter().any(|&t| irregular[t as usize]) {
                // Not a closed solid: no volume to tell outward from inward,
                // so keep the orientation most of the input winding agrees
                // with (by area).
                let (mut kept, mut flipped) = (0.0, 0.0);
                for &t in &queue {
                    if flip[t as usize] {
                        flipped += areas[t as usize];
                    } else {
                        kept += areas[t as usize];
                    }
                }
                if flipped > kept {
                    for &t in &queue {
                        flip[t as usize] = !flip[t as usize];
                    }
                }
                continue;
            }
            // Outward by signed volume (about the mesh centre).
            let mut vol = 0.0;
            for &t in &queue {
                let t = t as usize;
                let [a, b, c] = mesh.corners(t);
                let v = (a - center).dot((b - center).cross(c - center));
                vol += if flip[t] { -v } else { v };
            }
            if vol < 0.0 {
                for &t in &queue {
                    flip[t as usize] = !flip[t as usize];
                }
            }
        }
        let normals: Vec<DVec3> = (0..n)
            .map(|t| if flip[t] { -raw[t] } else { raw[t] })
            .collect();

        Some(Self {
            mesh,
            opts,
            tol,
            valid,
            normals,
            areas,
            centroids,
            adj_start,
            adj,
        })
    }

    fn links(&self, t: u32) -> &[u32] {
        &self.adj[self.adj_start[t as usize] as usize..self.adj_start[t as usize + 1] as usize]
    }

    // -- segmentation -------------------------------------------------------

    /// Smooth patches: connected triangles without creases between them,
    /// ordered by smallest triangle index.
    fn segment(&self) -> Vec<Vec<u32>> {
        let all: Vec<u32> = (0..self.mesh.triangles.len() as u32)
            .filter(|&t| self.valid[t as usize])
            .collect();
        self.segment_subset(&all, self.opts.crease_angle.cos())
    }

    /// Connected components of the sorted triangle set `tris` over edges
    /// whose facet normals have a dot product of at least `cos`.
    fn segment_subset(&self, tris: &[u32], cos: f64) -> Vec<Vec<u32>> {
        let mut parent: Vec<u32> = (0..tris.len() as u32).collect();
        fn find(p: &mut [u32], mut x: u32) -> u32 {
            while p[x as usize] != x {
                p[x as usize] = p[p[x as usize] as usize];
                x = p[x as usize];
            }
            x
        }
        for (i, &t) in tris.iter().enumerate() {
            for &u in self.links(t) {
                if u <= t || self.normals[t as usize].dot(self.normals[u as usize]) < cos {
                    continue;
                }
                let Ok(j) = tris.binary_search(&u) else {
                    continue;
                };
                let (a, b) = (find(&mut parent, i as u32), find(&mut parent, j as u32));
                if a != b {
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
        let mut index: Vec<u32> = vec![u32::MAX; tris.len()];
        let mut patches: Vec<Vec<u32>> = Vec::new();
        for (i, &t) in tris.iter().enumerate() {
            let r = find(&mut parent, i as u32) as usize;
            if index[r] == u32::MAX {
                index[r] = patches.len() as u32;
                patches.push(Vec::new());
            }
            patches[index[r] as usize].push(t);
        }
        patches
    }

    /// Exactly planar facet sets inside a patch that failed to fit: chains
    /// of facets within a tenth of a degree of each other that fit a plane within
    /// tolerance, with at least six facets and half a percent of the
    /// patch's area. A flat face can meet curved surface at a shallow
    /// angle (a 60 degree thread flank is 30 degrees from the flat end
    /// face), so the crease test alone merges them; but a flat set that
    /// large is a face in its own right.
    fn peel_planes(&self, patch: &[u32]) -> Vec<(Vec<u32>, Fit)> {
        let area: f64 = patch.iter().map(|&t| self.areas[t as usize]).sum();
        self.segment_subset(patch, 0.1f64.to_radians().cos())
            .into_iter()
            .filter(|c| {
                c.len() >= 6
                    && c.iter().map(|&t| self.areas[t as usize]).sum::<f64>() >= 0.005 * area
            })
            .filter_map(|c| {
                let fit = self.fit_region(&c, false)?;
                matches!(fit.surface, Surface::Plane { .. }).then_some((c, fit))
            })
            .collect()
    }

    /// Fit a patch; when it fits no single surface, peel large planes off
    /// it and re-segment the rest, else split it by seeded growth.
    fn process_patch(&self, s: &mut Scratch, patch: Vec<u32>, regions: &mut Vec<Region>) {
        // A helical fit is not tried on the whole patch: flat faces and
        // surfaces of revolution are consistent with a nearly axial screw
        // motion, so a thread fit would swallow a chamfer or an end face.
        // Threads are recognised on what is left after splitting.
        if let Some(fit) = self.fit_region(&patch, false) {
            regions.push(Region { tris: patch, fit });
            return;
        }
        let planes = self.peel_planes(&patch);
        if planes.is_empty() {
            self.split_patch(s, &patch, regions);
            return;
        }
        let mut taken: Vec<u32> = planes.iter().flat_map(|(c, _)| c.iter().copied()).collect();
        taken.sort_unstable();
        for (tris, fit) in planes {
            regions.push(Region { tris, fit });
        }
        let rest: Vec<u32> = patch
            .into_iter()
            .filter(|t| taken.binary_search(t).is_err())
            .collect();
        for piece in self.segment_subset(&rest, self.opts.crease_angle.cos()) {
            self.process_patch(s, piece, regions);
        }
    }

    // -- fitting ------------------------------------------------------------

    fn gather(&self, tris: &[u32]) -> Data {
        let mut ids: Vec<u32> = tris
            .iter()
            .flat_map(|&t| self.mesh.triangles[t as usize])
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Data {
            verts: ids
                .iter()
                .map(|&i| self.mesh.vertices[i as usize])
                .collect(),
            cents: tris.iter().map(|&t| self.centroids[t as usize]).collect(),
            norms: tris.iter().map(|&t| self.normals[t as usize]).collect(),
            w: tris.iter().map(|&t| self.areas[t as usize]).collect(),
        }
    }

    /// Fit the best surface to a set of triangles, or `None`.
    fn fit_region(&self, tris: &[u32], allow_helix: bool) -> Option<Fit> {
        self.fit_region_about(tris, allow_helix, None)
    }

    /// Like `fit_region`. With an axis `hint` (the axis of a thread in the
    /// same patch) only cylinders and cones about that axis are tried: a
    /// chamfer or runout on a thread is a surface of revolution about the
    /// thread's own axis, which a small piece of it cannot reveal by itself.
    fn fit_region_about(&self, tris: &[u32], allow_helix: bool, hint: Option<Axis>) -> Option<Fit> {
        if tris.is_empty() {
            return None;
        }
        let d = self.gather(tris);
        if let Some(axis) = hint {
            let cands: Vec<Fit> = [
                self.cylinder_candidate(&d, &axis),
                self.cone_candidate(&d, &axis),
            ]
            .into_iter()
            .flatten()
            .filter_map(|s| self.evaluate(&d, s))
            .collect();
            return self.choose(cands);
        }
        let mut cands: Vec<Fit> = Vec::new();
        if let Some(s) = self.plane_candidate(&d) {
            cands.extend(self.evaluate(&d, s));
        }
        let axis_fit = if tris.len() >= 4 {
            self.line_complex(&d)
        } else {
            None
        };
        // Two coaxial rings of vertices (or a ring and an apex) lie on a
        // sphere as well as on a cylinder or cone, and their normal lines
        // are concurrent, so the complex cannot see an axis. Such a band is
        // never a sphere or torus; its axis comes from the vertex spread.
        let ring = self.ring_axis(&d);
        let rich = ring.is_none()
            && axis_fit
                .as_ref()
                .is_none_or(|af| self.levels(&d, &af.axis) >= 3);
        if tris.len() >= 6 && rich {
            if let Some((c, r)) = fit_sphere(&d.verts) {
                if r < 1e3 * self.tol / self.opts.relative_tolerance {
                    cands.extend(self.evaluate(
                        &d,
                        Surface::Sphere {
                            center: c.to_array(),
                            radius: r,
                            side: Side::Outward,
                        },
                    ));
                }
            }
        }
        if let Some(axis) = axis_fit.as_ref().map(|af| af.axis).or(ring) {
            if let Some(s) = self.cylinder_candidate(&d, &axis) {
                cands.extend(self.evaluate(&d, s));
            }
            if let Some(s) = self.cone_candidate(&d, &axis) {
                cands.extend(self.evaluate(&d, s));
            }
            if tris.len() >= 12 && rich && axis_fit.is_some() {
                if let Some(s) = self.torus_candidate(&d, &axis) {
                    cands.extend(self.evaluate(&d, s));
                }
            }
        }
        let best = self.choose(cands);
        if best.is_some() {
            return best;
        }
        if allow_helix && tris.len() >= 16 {
            if let Some(af) = axis_fit {
                return self.helix_candidate(tris, &d, &af);
            }
        }
        None
    }

    /// Number of distinct axial positions (within tolerance) of the vertices.
    fn levels(&self, d: &Data, axis: &Axis) -> usize {
        let mut z: Vec<f64> = d.verts.iter().map(|v| axis.z(*v)).collect();
        z.sort_by(f64::total_cmp);
        1 + z.windows(2).filter(|w| w[1] - w[0] > self.tol).count()
    }

    /// Axis of a band of at most two coaxial rings: a principal direction
    /// of the vertices along which they occupy at most two levels.
    fn ring_axis(&self, d: &Data) -> Option<Axis> {
        if d.verts.len() < 4 {
            return None;
        }
        let mu = d.verts.iter().copied().sum::<DVec3>() / d.verts.len() as f64;
        let mut cov = [[0.0; 3]; 3];
        for v in &d.verts {
            outer_add(&mut cov, *v - mu, *v - mu, 1.0);
        }
        let (_, vecs) = sym_eigen(cov);
        vecs.iter().find_map(|dir| {
            let axis = Axis {
                origin: axis_origin(mu, *dir),
                dir: *dir,
            };
            (self.levels(d, &axis) <= 2).then_some(axis)
        })
    }

    /// The simplest candidate, unless a more complex one fits several
    /// times better.
    fn choose(&self, mut cands: Vec<Fit>) -> Option<Fit> {
        cands.sort_by_key(|c| kind_rank(&c.surface));
        let floor = 0.005 * self.tol;
        let mut best: Option<Fit> = None;
        for c in cands {
            match &best {
                None => best = Some(c),
                Some(b) => {
                    if c.rms.max(floor) * 3.0 < b.rms.max(floor) {
                        best = Some(c);
                    }
                }
            }
        }
        best
    }

    fn plane_candidate(&self, d: &Data) -> Option<Surface> {
        let wsum: f64 = d.w.iter().sum();
        if wsum <= 0.0 {
            return None;
        }
        let point = d
            .cents
            .iter()
            .zip(&d.w)
            .map(|(c, w)| *c * *w)
            .sum::<DVec3>()
            / wsum;
        let mu = d.verts.iter().copied().sum::<DVec3>() / d.verts.len() as f64;
        let mut cov = [[0.0; 3]; 3];
        for v in &d.verts {
            outer_add(&mut cov, *v - mu, *v - mu, 1.0);
        }
        let (_, vecs) = sym_eigen(cov);
        let mut n = vecs[0];
        let mean_n = d
            .norms
            .iter()
            .zip(&d.w)
            .map(|(n, w)| *n * *w)
            .sum::<DVec3>();
        if n.dot(mean_n) < 0.0 {
            n = -n;
        }
        Some(Surface::Plane {
            point: point.to_array(),
            normal: n.to_array(),
        })
    }

    /// Gauss-Newton refinement of a cylinder (axis point, axis direction,
    /// radius) against the vertices. Returns the refined axis and radius.
    fn refine_cylinder(&self, d: &Data, axis: &Axis, radius: f64) -> (Axis, f64) {
        let (mut ax, mut r) = (*axis, radius);
        for _ in 0..10 {
            let (u, w) = ax.dir.any_orthonormal_pair();
            let mut jtj = SMatrix::<f64, 5, 5>::zeros();
            let mut jtf = SVector::<f64, 5>::zeros();
            for v in &d.verts {
                let q = *v - ax.origin;
                let z = q.dot(ax.dir);
                let perp = q - ax.dir * z;
                let Some(h) = unit(perp) else { continue };
                let j = SVector::<f64, 5>::from_row_slice(&[
                    -h.dot(u),
                    -h.dot(w),
                    -z * h.dot(u),
                    -z * h.dot(w),
                    -1.0,
                ]);
                jtj += j * j.transpose();
                jtf += j * (perp.length() - r);
            }
            let Some(step) = jtj.lu().solve(&(-jtf)) else {
                break;
            };
            if !step.iter().all(|x| x.is_finite()) {
                break;
            }
            let dir = unit(ax.dir + u * step[2] + w * step[3]).unwrap_or(ax.dir);
            ax = Axis {
                origin: ax.origin + u * step[0] + w * step[1],
                dir,
            };
            r += step[4];
            if step.norm() < 1e-12 * (1.0 + r.abs()) {
                break;
            }
        }
        ax.origin = axis_origin(ax.origin, ax.dir);
        (ax, r)
    }

    fn cylinder_candidate(&self, d: &Data, axis: &Axis) -> Option<Surface> {
        let radius = d.verts.iter().map(|v| axis.rad(*v)).sum::<f64>() / d.verts.len() as f64;
        let (axis, radius) = if radius > 0.0 {
            self.refine_cylinder(d, axis, radius)
        } else {
            (*axis, radius)
        };
        let axis = &axis;
        (radius > 0.0).then(|| Surface::Cylinder {
            axis_point: axis.origin.to_array(),
            axis: canon_axis(axis.dir).to_array(),
            radius,
            side: Side::Outward,
            thread: None,
        })
    }

    fn cone_candidate(&self, d: &Data, axis: &Axis) -> Option<Surface> {
        let n = d.verts.len() as f64;
        let (mut sz, mut szz, mut sr, mut szr) = (0.0, 0.0, 0.0, 0.0);
        for v in &d.verts {
            let (z, r) = (axis.z(*v), axis.rad(*v));
            sz += z;
            szz += z * z;
            sr += r;
            szr += z * r;
        }
        let den = n * szz - sz * sz;
        if den <= 1e-18 * (1.0 + szz * szz) {
            return None;
        }
        let slope = (n * szr - sz * sr) / den;
        let r0 = (sr - slope * sz) / n;
        let half_angle = slope.abs().atan();
        if !(half_angle > 0.5f64.to_radians()) || half_angle > 88f64.to_radians() {
            return None;
        }
        let apex = axis.origin + axis.dir * (-r0 / slope);
        let dir = if slope > 0.0 { axis.dir } else { -axis.dir };
        apex.is_finite().then(|| Surface::Cone {
            apex: apex.to_array(),
            axis: dir.to_array(),
            half_angle,
            side: Side::Outward,
        })
    }

    fn torus_candidate(&self, d: &Data, axis: &Axis) -> Option<Surface> {
        let pts: Vec<(f64, f64)> = d.verts.iter().map(|v| (axis.z(*v), axis.rad(*v))).collect();
        let (zc, rc, rho) = fit_circle(&pts)?;
        if rc <= 2.0 * self.tol
            || rho > rc * 20.0
            || rc > 1e3 * self.tol / self.opts.relative_tolerance
        {
            return None;
        }
        let center = axis.origin + axis.dir * zc;
        Some(Surface::Torus {
            center: center.to_array(),
            axis: canon_axis(axis.dir).to_array(),
            major_radius: rc,
            minor_radius: rho,
            side: Side::Outward,
        })
    }

    /// Choose the side by area-weighted vote and verify rms and normals.
    fn evaluate(&self, d: &Data, mut s: Surface) -> Option<Fit> {
        let cos = self.opts.normal_angle.cos();
        let mut vote = 0.0;
        for ((c, n), w) in d.cents.iter().zip(&d.norms).zip(&d.w) {
            if let Some(m) = model_normal(&s, *c) {
                vote += w * n.dot(m);
            }
        }
        if vote < 0.0 {
            set_side(&mut s, Side::Inward);
        }
        let (mut bad, mut total) = (0.0, 0.0);
        for ((c, n), w) in d.cents.iter().zip(&d.norms).zip(&d.w) {
            total += w;
            match model_normal(&s, *c) {
                Some(m) if n.dot(m) >= cos => {}
                _ => bad += w,
            }
        }
        if bad > 0.1 * total {
            return None;
        }
        let rms = self.rms(d, &s);
        (rms <= self.tol).then_some(Fit { surface: s, rms })
    }

    fn rms(&self, d: &Data, s: &Surface) -> f64 {
        let sum: f64 = d.verts.iter().map(|v| model_dist(s, *v).powi(2)).sum();
        (sum / d.verts.len() as f64).sqrt()
    }

    /// Axis and pitch from the linear line complex of the normal lines.
    fn line_complex(&self, d: &Data) -> Option<AxisFit> {
        let wsum: f64 = d.w.iter().sum();
        if wsum <= 0.0 {
            return None;
        }
        let c0 = d
            .cents
            .iter()
            .zip(&d.w)
            .map(|(c, w)| *c * *w)
            .sum::<DVec3>()
            / wsum;
        let var: f64 = d
            .cents
            .iter()
            .zip(&d.w)
            .map(|(c, w)| (*c - c0).length_squared() * w)
            .sum::<f64>()
            / wsum;
        let scale = var.sqrt();
        if scale < 1e-9 * self.tol {
            return None;
        }
        let (mut amm, mut amn, mut ann) = ([[0.0; 3]; 3], [[0.0; 3]; 3], [[0.0; 3]; 3]);
        for ((c, n), w) in d.cents.iter().zip(&d.norms).zip(&d.w) {
            let p = (*c - c0) / scale;
            let m = p.cross(*n);
            let w = w / wsum;
            outer_add(&mut amm, m, m, w);
            outer_add(&mut amn, m, *n, w);
            outer_add(&mut ann, *n, *n, w);
        }
        let (lam, vecs) = sym_eigen(ann);
        let mut pinv = [[0.0; 3]; 3];
        for k in 0..3 {
            if lam[k] > 1e-4 * lam[2].max(1e-30) {
                outer_add(&mut pinv, vecs[k], vecs[k], 1.0 / lam[k]);
            }
        }
        // S = Amm - Amn pinv Anm, with Anm = Amn^T.
        let mut s = amm;
        for i in 0..3 {
            for j in 0..3 {
                let mut acc = 0.0;
                for a in 0..3 {
                    for b in 0..3 {
                        acc += amn[i][a] * pinv[a][b] * amn[j][b];
                    }
                }
                s[i][j] -= acc;
            }
        }
        for i in 0..3 {
            for j in i + 1..3 {
                let m = 0.5 * (s[i][j] + s[j][i]);
                s[i][j] = m;
                s[j][i] = m;
            }
        }
        let (sl, sv) = sym_eigen(s);
        if !(sl[1] > 1e-5 && sl[1] > 10.0 * sl[0].max(0.0)) {
            return None;
        }
        let c = sv[0];
        // cbar = -pinv * Anm * c, with Anm c = sum n (m . c) = Amn^T c.
        let anm_c = DVec3::new(
            amn[0][0] * c.x + amn[1][0] * c.y + amn[2][0] * c.z,
            amn[0][1] * c.x + amn[1][1] * c.y + amn[2][1] * c.z,
            amn[0][2] * c.x + amn[1][2] * c.y + amn[2][2] * c.z,
        );
        let cbar = -mat_vec(&pinv, anm_c);
        // Axial advance per radian, times 2 pi: the lead of one turn.
        let pitch = std::f64::consts::TAU * c.dot(cbar) * scale;
        let o = c0 + c.cross(cbar) * scale;
        if !(o.is_finite() && pitch.is_finite()) {
            return None;
        }
        // Residual: sine of the angle between normal and motion field.
        let (mut acc, mut bad) = (0.0, 0.0);
        let limit = 10f64.to_radians().sin();
        for ((cn, n), w) in d.cents.iter().zip(&d.norms).zip(&d.w) {
            let p = (*cn - c0) / scale;
            let v = cbar + c.cross(p);
            let len = v.length();
            if len > 1e-9 {
                let sine = n.dot(v) / len;
                acc += (w / wsum) * sine * sine;
                if sine.abs() > limit {
                    bad += w / wsum;
                }
            }
        }
        Some(AxisFit {
            axis: Axis {
                origin: axis_origin(o, c),
                dir: c,
            },
            pitch,
            resid: acc.sqrt(),
            bad,
        })
    }

    /// A thread flank: helical normal lines wrapping around the axis.
    fn helix_candidate(&self, tris: &[u32], d: &Data, af: &AxisFit) -> Option<Fit> {
        if af.pitch.abs() < 3.0 * self.tol
            || af.resid > self.opts.normal_angle.sin() * 0.5
            || af.bad > 0.03
            || !self.wraps(&d.verts, &af.axis)
        {
            return None;
        }
        let side = self.radial_side(d, &af.axis);
        let (surface, rms) = self.thread_surface(tris, &af.axis, af.pitch, side)?;
        Some(Fit { surface, rms })
    }

    /// Whether the corners of facet `t` lie on one line in the half plane
    /// of axial position and radius about `axis`: the facet is on a cone
    /// or cylinder about it (or a flat face across it, which has no slope).
    fn on_revolved_line(&self, axis: &Axis, t: u32) -> bool {
        let p = self.mesh.triangles[t as usize].map(|i| {
            let v = self.mesh.vertices[i as usize];
            (axis.z(v), axis.rad(v))
        });
        // Longest side as the base.
        let mut best = (0.0, 0, 1, 2);
        for (a, b, c) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
            let l = (p[a].0 - p[b].0).hypot(p[a].1 - p[b].1);
            if l > best.0 {
                best = (l, a, b, c);
            }
        }
        let (len, a, b, c) = best;
        if len < 2.0 * self.tol || (p[a].0 - p[b].0).abs() < 0.1 * len {
            return false;
        }
        let (dx, dy) = ((p[b].0 - p[a].0) / len, (p[b].1 - p[a].1) / len);
        let off = (p[c].0 - p[a].0) * dy - (p[c].1 - p[a].1) * dx;
        off.abs() <= 0.5 * self.tol
    }

    /// Fit a thread flank only.
    fn helix_only(&self, tris: &[u32]) -> Option<Fit> {
        if tris.len() < 16 {
            return None;
        }
        let d = self.gather(tris);
        let af = self.line_complex(&d)?;
        self.helix_candidate(tris, &d, &af)
    }

    /// Axis of the thread that dominates a patch, even if some chamfer or
    /// end-face facets inflate the helical residual.
    fn thread_axis(&self, patch: &[u32]) -> Option<Axis> {
        let d = self.gather(patch);
        let af = self.line_complex(&d)?;
        (af.pitch.abs() >= 3.0 * self.tol
            && af.resid <= self.opts.normal_angle.sin() * 0.5
            && self.wraps(&d.verts, &af.axis))
        .then_some(af.axis)
    }

    fn wraps(&self, verts: &[DVec3], axis: &Axis) -> bool {
        let (u, w) = axis.dir.any_orthonormal_pair();
        let mut seen = [false; 12];
        for v in verts {
            let d = *v - axis.origin;
            let ang = d.dot(w).atan2(d.dot(u));
            let bin = (((ang + std::f64::consts::PI) / std::f64::consts::TAU) * 12.0) as usize;
            seen[bin.min(11)] = true;
        }
        seen.iter().filter(|s| **s).count() as f64 >= self.opts.thread_wrap * 12.0
    }

    /// Side of a surface around an axis, by area-weighted vote of normals
    /// against the radial direction.
    fn radial_side(&self, d: &Data, axis: &Axis) -> Side {
        let mut vote = 0.0;
        for ((c, n), w) in d.cents.iter().zip(&d.norms).zip(&d.w) {
            let r = *c - axis.origin;
            if let Some(r) = unit(r - axis.dir * r.dot(axis.dir)) {
                vote += w * n.dot(r);
            }
        }
        if vote >= 0.0 {
            Side::Outward
        } else {
            Side::Inward
        }
    }

    /// A thread cylinder from region triangles: radii are the 5th and 95th
    /// percentile of the radial distance of the vertices. `rms` is the
    /// distance of the vertices from the band between the two radii. Pitch,
    /// hand and phase are refined from the vertices at the major radius.
    fn thread_surface(
        &self,
        tris: &[u32],
        axis: &Axis,
        pitch: f64,
        side: Side,
    ) -> Option<(Surface, f64)> {
        let ids = self.vertex_ids(tris);
        let mut rads: Vec<f64> = ids
            .iter()
            .map(|&i| axis.rad(self.mesh.vertices[i as usize]))
            .collect();
        rads.sort_by(f64::total_cmp);
        let n = rads.len();
        let minor = rads[((n - 1) as f64 * 0.05).round() as usize];
        let major = rads[((n - 1) as f64 * 0.95).round() as usize];
        if major - minor < 2.0 * self.tol || minor <= 0.0 {
            return None;
        }
        let sum: f64 = rads
            .iter()
            .map(|r| (minor - r).max(r - major).max(0.0).powi(2))
            .sum();
        let radius = match side {
            Side::Outward => major,
            Side::Inward => minor,
        };
        let (pitch, hand, phase) = self.thread_helix(&ids, axis, pitch.abs(), major, minor);
        Some((
            Surface::Cylinder {
                axis_point: axis.origin.to_array(),
                axis: canon_axis(axis.dir).to_array(),
                radius,
                side,
                thread: Some(Thread {
                    major_radius: major,
                    minor_radius: minor,
                    pitch: Some(pitch),
                    hand,
                    phase,
                }),
            },
            (sum / n as f64).sqrt(),
        ))
    }

    /// Lead, hand and phase of the helix through the vertices at the major
    /// radius (crest of an external thread, root of an internal one).
    ///
    /// A vertex at angle `theta` (right-hand about the canonical axis, from
    /// a reference direction) and height `z` on a helix of lead `L` and hand
    /// `h` (+1 right) has `2 pi z / L - h theta` constant modulo `2 pi`. The
    /// hand and lead maximising the concentration of that quantity over the
    /// vertices are the helix; its circular mean gives the crossing of the
    /// reference half-plane. The reference is the radial direction of the
    /// lowest-index vertex in the band, so it moves with the mesh.
    fn thread_helix(
        &self,
        ids: &[u32],
        axis: &Axis,
        pitch0: f64,
        major: f64,
        minor: f64,
    ) -> (f64, Option<Hand>, Option<ThreadPhase>) {
        let a = canon_axis(axis.dir);
        let band = 0.1 * (major - minor);
        let radial = |d: DVec3| d - a * d.dot(a);
        let crest: Vec<DVec3> = ids
            .iter()
            .map(|&i| self.mesh.vertices[i as usize] - axis.origin)
            .filter(|d| {
                let r = radial(*d).length();
                r >= major - band && r <= major + band
            })
            .collect();
        let none = (pitch0, None, None);
        if crest.len() < 8 || pitch0 <= 0.0 {
            return none;
        }
        let Some(reference) = unit(radial(crest[0])) else {
            return none;
        };
        let side = a.cross(reference);
        let zt: Vec<(f64, f64)> = crest
            .iter()
            .map(|d| (d.dot(a), d.dot(side).atan2(d.dot(reference))))
            .collect();
        let score = |lead: f64, h: f64| -> (f64, f64) {
            let (mut c, mut s) = (0.0, 0.0);
            for (z, th) in &zt {
                let ph = std::f64::consts::TAU * z / lead - h * th;
                c += ph.cos();
                s += ph.sin();
            }
            ((c * c + s * s).sqrt(), s.atan2(c))
        };
        let mut best = (-1.0, pitch0, 1.0);
        for h in [1.0, -1.0] {
            for k in -100..=100 {
                let lead = pitch0 * (1.0 + 0.001 * f64::from(k));
                let (r, _) = score(lead, h);
                if r > best.0 {
                    best = (r, lead, h);
                }
            }
        }
        let (center, h0) = (best.1, best.2);
        for k in -100..=100 {
            let lead = center * (1.0 + 0.00002 * f64::from(k));
            let (r, _) = score(lead, h0);
            if r > best.0 {
                best = (r, lead, h0);
            }
        }
        let (r, lead, h) = best;
        if r < 0.7 * zt.len() as f64 {
            return none;
        }
        let (_, ph) = score(lead, h);
        let offset = (ph * lead / std::f64::consts::TAU).rem_euclid(lead);
        (
            lead,
            Some(if h > 0.0 { Hand::Right } else { Hand::Left }),
            Some(ThreadPhase {
                reference: reference.to_array(),
                offset,
            }),
        )
    }

    // -- splitting patches that fit nothing ---------------------------------

    fn inlier(&self, s: &Surface, t: u32) -> bool {
        let tri = self.mesh.triangles[t as usize];
        let ok = tri
            .iter()
            .all(|&i| model_dist(s, self.mesh.vertices[i as usize]) <= 1.5 * self.tol);
        ok && model_normal(s, self.centroids[t as usize])
            .is_some_and(|m| m.dot(self.normals[t as usize]) >= self.opts.normal_angle.cos())
    }

    /// Breadth-first collection within the pool, accepting neighbours that
    /// pass `test`, up to `limit` triangles.
    fn collect(
        &self,
        s: &mut Scratch,
        seed: u32,
        limit: usize,
        test: &dyn Fn(u32) -> bool,
    ) -> Vec<u32> {
        s.cur += 1;
        let stamp = s.cur;
        let mut queue = vec![seed];
        s.stamp[seed as usize] = stamp;
        let mut head = 0;
        while head < queue.len() && queue.len() < limit {
            let t = queue[head];
            head += 1;
            for &u in self.links(t) {
                if s.pool[u as usize] && s.stamp[u as usize] != stamp && test(u) {
                    s.stamp[u as usize] = stamp;
                    queue.push(u);
                }
            }
        }
        queue
    }

    fn split_patch(&self, s: &mut Scratch, patch: &[u32], out: &mut Vec<Region>) {
        const NEIGHBOURHOOD: usize = 30;
        for &t in patch {
            s.pool[t as usize] = true;
        }
        // An extraction must be a sizeable part of the patch, or free-form
        // surface would shatter into tolerance-sized flat or round bits.
        let patch_area: f64 = patch.iter().map(|&t| self.areas[t as usize]).sum();
        let min_area = 0.005 * patch_area;
        let min_extract = 8;
        // A small surface in a big patch (a chamfer on a thread) is hit by
        // few seeds, so the sample grows with the patch.
        let seeds = (patch.len() / 32).clamp(24, 256);
        let mut rng = Lcg(0x9E37_79B9_7F4A_7C15 ^ u64::from(patch[0]));
        let mut remaining: Vec<u32> = patch.to_vec();
        let hint = self.thread_axis(patch);
        let (mut failures, mut rounds) = (0, 0);
        while remaining.len() >= min_extract && failures < 4 && rounds < 200 {
            rounds += 1;
            let stride = (remaining.len() / 2000).max(1);
            let mut best: Option<(usize, Fit, u32)> = None;
            // About a thread axis, the candidates are the facets that lie on
            // some cone or cylinder about it (their corners are collinear in
            // the axial-radial half plane) and seeds are spread evenly over
            // them; otherwise seeds are drawn by the LCG.
            let revolve: Vec<u32> = match &hint {
                Some(h) => remaining
                    .iter()
                    .copied()
                    .filter(|&t| self.on_revolved_line(h, t))
                    .collect(),
                None => Vec::new(),
            };
            let pool = if hint.is_some() { &revolve } else { &remaining };
            if pool.is_empty() {
                failures += 1;
                continue;
            }
            // Sorted once per round. Cloning and sorting inside the seed
            // loop redoes the same work hundreds of times on a threaded
            // STL (one seed per few dozen triangles, up to 256 seeds).
            let mut sorted_revolve = revolve.clone();
            sorted_revolve.sort_unstable();
            for k in 0..seeds {
                let seed = if hint.is_some() {
                    pool[(k * pool.len() / seeds).min(pool.len() - 1)]
                } else {
                    pool[(rng.next() % pool.len() as u64) as usize]
                };
                let nb = if hint.is_some() {
                    self.collect(s, seed, NEIGHBOURHOOD, &|u| {
                        sorted_revolve.binary_search(&u).is_ok()
                    })
                } else {
                    self.collect(s, seed, NEIGHBOURHOOD, &|_| true)
                };
                if nb.len() < 4 {
                    continue;
                }
                // A torus is underdetermined by a small neighbourhood: any
                // curved strip fits one.
                let Some(fit) = self
                    .fit_region_about(&nb, false, hint)
                    .filter(|f| kind_rank(&f.surface) < 4)
                else {
                    continue;
                };
                let score = remaining
                    .iter()
                    .step_by(stride)
                    .filter(|&&t| self.inlier(&fit.surface, t))
                    .count();
                if best.as_ref().is_none_or(|b| score > b.0) {
                    best = Some((score, fit, seed));
                }
            }
            let Some((_, mut fit, seed)) = best else {
                failures += 1;
                continue;
            };
            let mut grown: Vec<u32> = Vec::new();
            for _ in 0..3 {
                let surf = fit.surface.clone();
                let g = self.collect(s, seed, usize::MAX, &|u| self.inlier(&surf, u));
                match self.fit_region_about(&g, false, hint) {
                    Some(f) => {
                        fit = f;
                        grown = g;
                    }
                    None => break,
                }
            }
            let grown_area: f64 = grown.iter().map(|&t| self.areas[t as usize]).sum();
            if grown.len() < min_extract || grown_area < min_area {
                failures += 1;
                continue;
            }
            // A chamfer, countersink or runout goes all the way round the
            // thread's axis; a piece of flank that happens to fit a cone
            // does not.
            if let Some(h) = &hint {
                if !self.wraps(&self.gather(&grown).verts, h) {
                    failures += 1;
                    continue;
                }
            }
            failures = 0;
            for &t in &grown {
                s.pool[t as usize] = false;
            }
            remaining.retain(|&t| s.pool[t as usize]);
            grown.sort_unstable();
            out.push(Region { tris: grown, fit });
        }
        // What a thread patch has left after its chamfers are taken out is
        // flank, possibly in several pieces: fit it together as one helix.
        if hint.is_some() && !remaining.is_empty() {
            let mut rest = remaining.clone();
            rest.sort_unstable();
            if let Some(fit) = self.helix_only(&rest) {
                for &t in patch {
                    s.pool[t as usize] = false;
                }
                out.push(Region { tris: rest, fit });
                return;
            }
        }
        // Leftover connected pieces may still fit as a whole.
        let leftover = remaining.clone();
        for &seed in &leftover {
            if !s.pool[seed as usize] {
                continue;
            }
            let mut comp = self.collect(s, seed, usize::MAX, &|_| true);
            for &t in &comp {
                s.pool[t as usize] = false;
            }
            comp.sort_unstable();
            let area: f64 = comp.iter().map(|&t| self.areas[t as usize]).sum();
            if area < min_area {
                continue;
            }
            if let Some(fit) = self.fit_region(&comp, true) {
                out.push(Region { tris: comp, fit });
            }
        }
        for &t in patch {
            s.pool[t as usize] = false;
        }
    }

    // -- merging ------------------------------------------------------------

    fn coaxial(&self, a: &Axis, b: &Axis) -> bool {
        if a.dir.dot(b.dir).abs() < 3f64.to_radians().cos() {
            return false;
        }
        let d = b.origin - a.origin;
        (d - a.dir * d.dot(a.dir)).length() <= 4.0 * self.tol
    }

    fn compatible(&self, a: &Surface, b: &Surface) -> bool {
        let tol = self.tol;
        let cos = 2f64.to_radians().cos();
        match (a, b) {
            (
                Surface::Plane {
                    point: p1,
                    normal: n1,
                },
                Surface::Plane {
                    point: p2,
                    normal: n2,
                },
            ) => {
                let (p1, n1, p2, n2) = (arr(*p1), arr(*n1), arr(*p2), arr(*n2));
                n1.dot(n2) > 3f64.to_radians().cos()
                    && (p2 - p1).dot(n1).abs() < tol
                    && (p1 - p2).dot(n2).abs() < tol
            }
            (
                Surface::Cylinder {
                    axis_point: o1,
                    axis: a1,
                    radius: r1,
                    side: s1,
                    thread: None,
                },
                Surface::Cylinder {
                    axis_point: o2,
                    axis: a2,
                    radius: r2,
                    side: s2,
                    thread: None,
                },
            ) => {
                let (a1, a2, d) = (arr(*a1), arr(*a2), arr(*o2) - arr(*o1));
                s1 == s2
                    && a1.dot(a2).abs() > cos
                    && (d - a1 * d.dot(a1)).length() < tol
                    && (r1 - r2).abs() < tol
            }
            (
                Surface::Cone {
                    apex: p1,
                    axis: a1,
                    half_angle: h1,
                    side: s1,
                },
                Surface::Cone {
                    apex: p2,
                    axis: a2,
                    half_angle: h2,
                    side: s2,
                },
            ) => {
                s1 == s2
                    && arr(*a1).dot(arr(*a2)) > cos
                    && (arr(*p1) - arr(*p2)).length() < 2.0 * tol
                    && (h1 - h2).abs() < 0.03
            }
            (
                Surface::Sphere {
                    center: c1,
                    radius: r1,
                    side: s1,
                },
                Surface::Sphere {
                    center: c2,
                    radius: r2,
                    side: s2,
                },
            ) => s1 == s2 && (arr(*c1) - arr(*c2)).length() < tol && (r1 - r2).abs() < tol,
            (
                Surface::Torus {
                    center: c1,
                    axis: a1,
                    major_radius: m1,
                    minor_radius: n1,
                    side: s1,
                },
                Surface::Torus {
                    center: c2,
                    axis: a2,
                    major_radius: m2,
                    minor_radius: n2,
                    side: s2,
                },
            ) => {
                s1 == s2
                    && arr(*a1).dot(arr(*a2)).abs() > cos
                    && (arr(*c1) - arr(*c2)).length() < tol
                    && (m1 - m2).abs() < tol
                    && (n1 - n2).abs() < tol
            }
            _ => false,
        }
    }

    /// Sorted unique vertex ids of a region.
    fn vertex_ids(&self, tris: &[u32]) -> Vec<u32> {
        let mut ids: Vec<u32> = tris
            .iter()
            .flat_map(|&t| self.mesh.triangles[t as usize])
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Pairs of regions that share a vertex, ascending.
    fn touching(&self, regions: &[Region]) -> Vec<(usize, usize)> {
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (i, r) in regions.iter().enumerate() {
            for v in self.vertex_ids(&r.tris) {
                pairs.push((v, i as u32));
            }
        }
        pairs.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < pairs.len() {
            let mut j = i;
            while j < pairs.len() && pairs[j].0 == pairs[i].0 {
                j += 1;
            }
            if j - i <= 16 {
                for a in i..j {
                    for b in a + 1..j {
                        out.push((pairs[a].1 as usize, pairs[b].1 as usize));
                    }
                }
            }
            i = j;
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn merge_adjacent(&self, regions: &mut Vec<Region>) {
        for _ in 0..3 {
            let pairs = self.touching(regions);
            let n = regions.len();
            let mut parent: Vec<usize> = (0..n).collect();
            fn find(p: &mut [usize], mut x: usize) -> usize {
                while p[x] != x {
                    p[x] = p[p[x]];
                    x = p[x];
                }
                x
            }
            let mut any = false;
            for (a, b) in pairs {
                if self.compatible(&regions[a].fit.surface, &regions[b].fit.surface) {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    if ra != rb {
                        parent[ra.max(rb)] = ra.min(rb);
                        any = true;
                    }
                }
            }
            if !any {
                return;
            }
            let mut groups: Vec<Vec<usize>> = vec![Vec::new(); n];
            for i in 0..n {
                let r = find(&mut parent, i);
                groups[r].push(i);
            }
            let mut changed = false;
            let mut dead = vec![false; n];
            let mut replaced: Vec<(usize, Region)> = Vec::new();
            for g in groups.iter().filter(|g| g.len() > 1) {
                let mut tris: Vec<u32> = g
                    .iter()
                    .flat_map(|&i| regions[i].tris.iter().copied())
                    .collect();
                tris.sort_unstable();
                if let Some(fit) = self.fit_region(&tris, false) {
                    if kind_rank(&fit.surface) == kind_rank(&regions[g[0]].fit.surface) {
                        for &i in g {
                            dead[i] = true;
                        }
                        replaced.push((g[0], Region { tris, fit }));
                        changed = true;
                    }
                }
            }
            if !changed {
                return;
            }
            let mut next: Vec<Region> = Vec::new();
            let mut slots: Vec<Option<Region>> =
                std::mem::take(regions).into_iter().map(Some).collect();
            let mut by_first: Vec<Option<Region>> = (0..n).map(|_| None).collect();
            for (first, r) in replaced {
                by_first[first] = Some(r);
            }
            for i in 0..n {
                if let Some(r) = by_first[i].take() {
                    next.push(r);
                } else if !dead[i] {
                    next.extend(slots[i].take());
                }
            }
            *regions = next;
        }
    }

    fn thread_of(fit: &Fit) -> Option<(Axis, Side, Thread, f64)> {
        match &fit.surface {
            Surface::Cylinder {
                axis_point,
                axis,
                side,
                thread: Some(t),
                ..
            } => Some((
                Axis {
                    origin: arr(*axis_point),
                    dir: arr(*axis),
                },
                *side,
                *t,
                t.pitch.unwrap_or(0.0),
            )),
            _ => None,
        }
    }

    /// Merge thread flanks sharing an axis into one thread cylinder, and
    /// absorb adjacent coaxial crest and root strips.
    fn merge_threads(&self, regions: &mut Vec<Region>) {
        let idx: Vec<usize> = (0..regions.len())
            .filter(|&i| Self::thread_of(&regions[i].fit).is_some())
            .collect();
        if idx.is_empty() {
            return;
        }
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &i in &idx {
            let (ai, si, _, pi) = Self::thread_of(&regions[i].fit).unwrap();
            let found = groups.iter_mut().find(|g| {
                let (ag, sg, _, pg) = Self::thread_of(&regions[g[0]].fit).unwrap();
                sg == si && self.coaxial(&ag, &ai) && (pg - pi).abs() <= 0.15 * pg.max(pi)
            });
            match found {
                Some(g) => g.push(i),
                None => groups.push(vec![i]),
            }
        }
        let mut remove = vec![false; regions.len()];
        let mut new_regions: Vec<Region> = Vec::new();
        for g in groups {
            let (axis, side, _, _) = Self::thread_of(&regions[g[0]].fit).unwrap();
            let mut pitches: Vec<(f64, f64)> = g
                .iter()
                .map(|&i| {
                    let area: f64 = regions[i]
                        .tris
                        .iter()
                        .map(|&t| self.areas[t as usize])
                        .sum();
                    (Self::thread_of(&regions[i].fit).unwrap().3, area)
                })
                .collect();
            pitches.sort_by(|a, b| a.0.total_cmp(&b.0));
            let half: f64 = pitches.iter().map(|p| p.1).sum::<f64>() / 2.0;
            let mut acc = 0.0;
            let mut pitch = pitches[0].0;
            for (p, a) in &pitches {
                acc += a;
                pitch = *p;
                if acc >= half {
                    break;
                }
            }
            let mut tris: Vec<u32> = g
                .iter()
                .flat_map(|&i| regions[i].tris.iter().copied())
                .collect();
            let mut members = g.clone();
            // Absorb adjacent coaxial plain cylinders inside the thread band.
            loop {
                let verts = self.vertex_ids(&tris);
                let mut grew = false;
                let Some((
                    Surface::Cylinder {
                        thread: Some(th), ..
                    },
                    _,
                )) = self.thread_surface(&tris, &axis, pitch, side)
                else {
                    break;
                };
                for (j, r) in regions.iter().enumerate() {
                    if remove[j] || members.contains(&j) {
                        continue;
                    }
                    let Surface::Cylinder {
                        axis_point,
                        axis: a,
                        radius,
                        side: s,
                        thread: None,
                    } = &r.fit.surface
                    else {
                        continue;
                    };
                    let other = Axis {
                        origin: arr(*axis_point),
                        dir: arr(*a),
                    };
                    if *s != side
                        || !self.coaxial(&axis, &other)
                        || *radius < th.minor_radius - 2.0 * self.tol
                        || *radius > th.major_radius + 2.0 * self.tol
                    {
                        continue;
                    }
                    let touches = self
                        .vertex_ids(&r.tris)
                        .iter()
                        .any(|v| verts.binary_search(v).is_ok());
                    if touches {
                        tris.extend(r.tris.iter().copied());
                        members.push(j);
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
            tris.sort_unstable();
            if let Some((surface, rms)) = self.thread_surface(&tris, &axis, pitch, side) {
                for &m in &members {
                    remove[m] = true;
                }
                new_regions.push(Region {
                    tris,
                    fit: Fit { surface, rms },
                });
            }
        }
        let mut next: Vec<Region> = Vec::new();
        for (i, r) in std::mem::take(regions).into_iter().enumerate() {
            if !remove[i] {
                next.push(r);
            }
        }
        next.extend(new_regions);
        *regions = next;
    }

    /// Where a thread meets a chamfer, countersink or runout, a few facets
    /// of distorted flank can fit some small curved surface by accident.
    /// Drop curved regions below 3% of an adjacent thread's area whose axis
    /// is not the thread's: a real chamfer or countersink is coaxial.
    fn drop_thread_fragments(&self, regions: &mut Vec<Region>) {
        let threads: Vec<(usize, Axis, f64)> = regions
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let (axis, ..) = Self::thread_of(&r.fit)?;
                let area = r.tris.iter().map(|&t| self.areas[t as usize]).sum();
                Some((i, axis, area))
            })
            .collect();
        if threads.is_empty() {
            return;
        }
        let touching = self.touching(regions);
        let mut drop = vec![false; regions.len()];
        for (j, r) in regions.iter().enumerate() {
            let axis = match &r.fit.surface {
                Surface::Plane { .. } => continue,
                Surface::Cylinder {
                    thread: Some(_), ..
                } => continue,
                Surface::Cylinder {
                    axis_point, axis, ..
                } => Some((arr(*axis_point), arr(*axis))),
                Surface::Cone { apex, axis, .. } => Some((arr(*apex), arr(*axis))),
                Surface::Torus { center, axis, .. } => Some((arr(*center), arr(*axis))),
                Surface::Sphere { .. } => None,
            };
            let area: f64 = r.tris.iter().map(|&t| self.areas[t as usize]).sum();
            for (i, thread_axis, thread_area) in &threads {
                let adjacent = touching.contains(&(j.min(*i), j.max(*i)));
                let coaxial = axis
                    .is_some_and(|(origin, dir)| self.coaxial(thread_axis, &Axis { origin, dir }));
                if adjacent && !coaxial && area < 0.03 * thread_area {
                    drop[j] = true;
                }
            }
        }
        let mut k = 0;
        regions.retain(|_| {
            k += 1;
            !drop[k - 1]
        });
    }

    // -- output -------------------------------------------------------------

    fn finish(&self, regions: Vec<Region>) -> Vec<Feature> {
        let total: f64 = regions
            .iter()
            .flat_map(|r| r.tris.iter())
            .map(|&t| self.areas[t as usize])
            .sum();
        struct Item {
            rank: usize,
            key: i64,
            first: u32,
            feature: Feature,
        }
        let mut items: Vec<Item> = Vec::new();
        for r in regions {
            let area: f64 = r.tris.iter().map(|&t| self.areas[t as usize]).sum();
            let mut tris = r.tris;
            tris.sort_unstable();
            let verts = self.vertex_ids(&tris);
            let span = |origin: DVec3, dir: DVec3| {
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for &v in &verts {
                    let z = (self.mesh.vertices[v as usize] - origin).dot(dir);
                    lo = lo.min(z);
                    hi = hi.max(z);
                }
                [lo, hi]
            };
            let axial_span = match &r.fit.surface {
                Surface::Plane { .. } | Surface::Sphere { .. } => None,
                Surface::Cylinder {
                    axis_point, axis, ..
                } => Some(span(arr(*axis_point), arr(*axis))),
                Surface::Cone { apex, axis, .. } => Some(span(arr(*apex), arr(*axis))),
                Surface::Torus { center, axis, .. } => Some(span(arr(*center), arr(*axis))),
            };
            let rank = kind_rank(&r.fit.surface);
            items.push(Item {
                rank,
                key: if total > 0.0 {
                    (area / total * 1e9).round() as i64
                } else {
                    0
                },
                first: tris[0],
                feature: Feature {
                    id: String::new(),
                    surface: r.fit.surface,
                    area,
                    triangles: tris,
                    axial_span,
                    rms_error: r.fit.rms,
                },
            });
        }
        items.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then(b.key.cmp(&a.key))
                .then(a.first.cmp(&b.first))
        });
        let mut counts = [0usize; 5];
        items
            .into_iter()
            .map(|mut it| {
                it.feature.id = format!("{}_{}", kind_name(it.rank), counts[it.rank]);
                counts[it.rank] += 1;
                it.feature
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mates::test_meshes::*;
    use crate::mates::types::Pose;
    use glam::DQuat;
    use std::f64::consts::PI;

    // -- helpers -------------------------------------------------------------

    fn fit(mesh: &Mesh) -> Vec<Feature> {
        fit_features(mesh, &FitOptions::default())
    }

    fn of_kind<'a>(f: &'a [Feature], kind: &str) -> Vec<&'a Feature> {
        f.iter()
            .filter(|x| x.id.starts_with(&format!("{kind}_")))
            .collect()
    }

    fn flip_all(m: &Mesh) -> Mesh {
        Mesh {
            vertices: m.vertices.clone(),
            triangles: m.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect(),
        }
    }

    fn flip_some(m: &Mesh) -> Mesh {
        Mesh {
            vertices: m.vertices.clone(),
            triangles: m
                .triangles
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if (i * 7 + i / 3) % 3 == 0 {
                        [t[0], t[2], t[1]]
                    } else {
                        *t
                    }
                })
                .collect(),
        }
    }

    fn assert_close(a: f64, b: f64, tol: f64, what: &str) {
        assert!((a - b).abs() <= tol, "{what}: {a} vs {b} (tol {tol})");
    }

    /// Parallel check for axes (sign free).
    fn parallel(a: [f64; 3], b: [f64; 3]) -> bool {
        arr(a).dot(arr(b)).abs() > 1.0 - 1e-6
    }

    fn cyl_params(f: &Feature) -> ([f64; 3], [f64; 3], f64, Side, Option<Thread>) {
        match &f.surface {
            Surface::Cylinder {
                axis_point,
                axis,
                radius,
                side,
                thread,
            } => (*axis_point, *axis, *radius, *side, *thread),
            s => panic!("not a cylinder: {s:?}"),
        }
    }

    // -- tests ---------------------------------------------------------------

    #[test]
    fn box_gives_six_planes() {
        let f = fit(&cuboid(10.0, 20.0, 30.0));
        assert_eq!(f.len(), 6, "{f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 6);
        let mut areas: Vec<f64> = f.iter().map(|x| x.area).collect();
        areas.sort_by(f64::total_cmp);
        assert_close(areas[5], 600.0, 1e-9, "largest face");
        for x in &f {
            assert_eq!(x.triangles.len(), 2);
        }
    }

    #[test]
    fn capped_cylinder_fine_and_coarse() {
        for m in [12, 64] {
            let mesh = cylinder(m, 5.0, 20.0);
            let f = fit(&mesh);
            assert_eq!(f.len(), 3, "m={m}: {f:#?}");
            assert_eq!(of_kind(&f, "plane").len(), 2);
            let c = of_kind(&f, "cylinder");
            assert_eq!(c.len(), 1);
            let (p, a, r, side, thread) = cyl_params(c[0]);
            assert_close(
                r,
                5.0,
                0.01 * 5.0 * (1.0 - (PI / m as f64).cos()) + 1e-6,
                "radius",
            );
            assert!(parallel(a, [0.0, 0.0, 1.0]));
            assert!(p[0].abs() < 1e-6 && p[1].abs() < 1e-6);
            assert_eq!(side, Side::Outward);
            assert!(thread.is_none());
            let span = c[0].axial_span.unwrap();
            assert_close(span[1] - span[0], 20.0, 1e-9, "span");
            for pl in of_kind(&f, "plane") {
                assert!(pl.rms_error < 1e-9);
            }
        }
    }

    #[test]
    fn bore_is_inward() {
        for m in [12, 64] {
            let f = fit(&tube(m, 4.0, 8.0, 10.0));
            let c = of_kind(&f, "cylinder");
            assert_eq!(c.len(), 2, "m={m}: {f:#?}");
            assert_eq!(of_kind(&f, "plane").len(), 2);
            let mut sides: Vec<(f64, Side)> = c
                .iter()
                .map(|x| {
                    let (_, _, r, s, _) = cyl_params(x);
                    (r, s)
                })
                .collect();
            sides.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_close(sides[0].0, 4.0, 1e-6, "bore radius");
            assert_eq!(sides[0].1, Side::Inward);
            assert_close(sides[1].0, 8.0, 1e-6, "outer radius");
            assert_eq!(sides[1].1, Side::Outward);
        }
    }

    #[test]
    fn cone_is_recovered() {
        for m in [12, 64] {
            let f = fit(&cone(m, 6.0, 10.0));
            assert_eq!(f.len(), 2, "m={m}: {f:#?}");
            let c = of_kind(&f, "cone");
            assert_eq!(c.len(), 1);
            match &c[0].surface {
                Surface::Cone {
                    apex,
                    axis,
                    half_angle,
                    side,
                } => {
                    assert_close(*half_angle, (6.0f64 / 10.0).atan(), 1e-6, "half angle");
                    assert!(arr(*apex).distance(DVec3::new(0.0, 0.0, 10.0)) < 1e-6);
                    // From the apex into the cone: down along -z.
                    assert!(arr(*axis).dot(DVec3::NEG_Z) > 1.0 - 1e-9);
                    assert_eq!(*side, Side::Outward);
                }
                s => panic!("{s:?}"),
            }
            let span = c[0].axial_span.unwrap();
            assert_close(span[0], 0.0, 1e-9, "span lo");
            assert_close(span[1], 10.0, 1e-9, "span hi");
        }
    }

    #[test]
    fn sphere_is_recovered() {
        for m in [12, 64] {
            let mut mesh = sphere(m, 7.0);
            for v in &mut mesh.vertices {
                *v += DVec3::new(1.0, -2.0, 3.0);
            }
            let f = fit(&mesh);
            assert_eq!(f.len(), 1, "m={m}: {f:#?}");
            match &f[0].surface {
                Surface::Sphere {
                    center,
                    radius,
                    side,
                } => {
                    assert_close(*radius, 7.0, 1e-6, "radius");
                    assert!(arr(*center).distance(DVec3::new(1.0, -2.0, 3.0)) < 1e-6);
                    assert_eq!(*side, Side::Outward);
                }
                s => panic!("{s:?}"),
            }
        }
    }

    #[test]
    fn torus_is_recovered() {
        for m in [12, 48] {
            let f = fit(&torus(m, 10.0, 3.0));
            assert_eq!(f.len(), 1, "m={m}: {f:#?}");
            match &f[0].surface {
                Surface::Torus {
                    center,
                    axis,
                    major_radius,
                    minor_radius,
                    side,
                } => {
                    assert_close(*major_radius, 10.0, 1e-6, "major");
                    assert_close(*minor_radius, 3.0, 1e-6, "minor");
                    assert!(arr(*center).length() < 1e-6);
                    assert!(parallel(*axis, [0.0, 0.0, 1.0]));
                    assert_eq!(*side, Side::Outward);
                }
                s => panic!("{s:?}"),
            }
        }
    }

    #[test]
    fn winding_does_not_matter() {
        let meshes = [
            cylinder(32, 5.0, 12.0),
            tube(24, 3.0, 6.0, 8.0),
            sphere(24, 4.0),
            cuboid(3.0, 4.0, 5.0),
            hex_nut(24, 4, Some((1.5, 3.5, 4.0)), 0.0),
            iso_screw(48, 0.9),
            iso_nut(48, 0.9),
            washer(48),
        ];
        for mesh in meshes {
            let base = fit(&mesh);
            assert!(!base.is_empty());
            assert_moved(&base, &fit(&flip_all(&mesh)), &Pose::IDENTITY);
            assert_moved(&base, &fit(&flip_some(&mesh)), &Pose::IDENTITY);
        }
    }

    #[test]
    fn screw_thread_is_one_cylinder() {
        let (pitch, minor, major) = (1.5, 3.5, 4.0);
        let mesh = screw(32, 6, pitch, minor, major);
        let f = fit(&mesh);
        let c = of_kind(&f, "cylinder");
        assert_eq!(c.len(), 1, "{f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 2, "{f:#?}");
        assert_eq!(f.len(), 3, "{f:#?}");
        let (p, a, r, side, thread) = cyl_params(c[0]);
        let th = thread.expect("thread");
        assert_eq!(side, Side::Outward);
        assert_close(th.major_radius, major, 0.02, "major");
        assert_close(th.minor_radius, minor, 0.02, "minor");
        assert_close(th.pitch.unwrap(), pitch, 0.05 * pitch, "pitch");
        assert_close(r, th.major_radius, 1e-12, "radius is major");
        assert!(parallel(a, [0.0, 0.0, 1.0]));
        assert!(p[0].abs() < 0.02 && p[1].abs() < 0.02);
    }

    #[test]
    fn nut_with_threaded_bore() {
        let (pitch, minor, major) = (1.5, 3.5, 4.0);
        let mesh = hex_nut(24, 4, Some((pitch, minor, major)), 0.0);
        let f = fit(&mesh);
        let c = of_kind(&f, "cylinder");
        assert_eq!(c.len(), 1, "{f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
        let (_, _, r, side, thread) = cyl_params(c[0]);
        let th = thread.expect("thread");
        assert_eq!(side, Side::Inward);
        assert_close(r, th.minor_radius, 1e-12, "radius is minor");
        assert_close(th.minor_radius, minor, 0.02, "minor");
        assert_close(th.major_radius, major, 0.02, "major");
        assert_close(th.pitch.unwrap(), pitch, 0.05 * pitch, "pitch");
    }

    #[test]
    fn nut_with_plain_bore() {
        let f = fit(&hex_nut(24, 0, None, 4.2));
        let c = of_kind(&f, "cylinder");
        assert_eq!(c.len(), 1, "{f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
        let (_, a, r, side, thread) = cyl_params(c[0]);
        assert!(thread.is_none());
        assert_eq!(side, Side::Inward);
        assert_close(r, 4.2, 1e-6, "bore radius");
        assert!(parallel(a, [0.0, 0.0, 1.0]));
    }

    /// Features of `b` equal those of `a` moved by `pose` (axes up to sign).
    fn assert_moved(a: &[Feature], b: &[Feature], pose: &Pose) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.id, y.id);
            assert_eq!(x.triangles, y.triangles);
            match (&x.surface, &y.surface) {
                (
                    Surface::Plane {
                        point: p1,
                        normal: n1,
                    },
                    Surface::Plane {
                        point: p2,
                        normal: n2,
                    },
                ) => {
                    assert!(pose.apply_vector(arr(*n1)).distance(arr(*n2)) < 1e-6);
                    let d = (pose.apply(arr(*p1)) - arr(*p2)).dot(arr(*n2));
                    assert!(d.abs() < 1e-6);
                }
                (
                    Surface::Cylinder {
                        axis: a1,
                        radius: r1,
                        side: s1,
                        thread: t1,
                        ..
                    },
                    Surface::Cylinder {
                        axis: a2,
                        radius: r2,
                        side: s2,
                        thread: t2,
                        ..
                    },
                ) => {
                    assert!(pose.apply_vector(arr(*a1)).dot(arr(*a2)).abs() > 1.0 - 1e-6);
                    assert_close(*r1, *r2, 1e-6, "radius");
                    assert_eq!(s1, s2);
                    assert_eq!(t1.is_some(), t2.is_some());
                    if let (Some(t1), Some(t2)) = (t1, t2) {
                        assert_close(t1.pitch.unwrap(), t2.pitch.unwrap(), 1e-3, "pitch");
                    }
                }
                (
                    Surface::Cone {
                        apex: p1,
                        axis: a1,
                        half_angle: h1,
                        ..
                    },
                    Surface::Cone {
                        apex: p2,
                        axis: a2,
                        half_angle: h2,
                        ..
                    },
                ) => {
                    assert!(pose.apply(arr(*p1)).distance(arr(*p2)) < 1e-6);
                    assert!(pose.apply_vector(arr(*a1)).distance(arr(*a2)) < 1e-6);
                    assert_close(*h1, *h2, 1e-6, "half angle");
                }
                (
                    Surface::Sphere {
                        center: c1,
                        radius: r1,
                        ..
                    },
                    Surface::Sphere {
                        center: c2,
                        radius: r2,
                        ..
                    },
                ) => {
                    assert!(pose.apply(arr(*c1)).distance(arr(*c2)) < 1e-6);
                    assert_close(*r1, *r2, 1e-6, "radius");
                }
                (
                    Surface::Torus {
                        center: c1,
                        major_radius: m1,
                        minor_radius: n1,
                        ..
                    },
                    Surface::Torus {
                        center: c2,
                        major_radius: m2,
                        minor_radius: n2,
                        ..
                    },
                ) => {
                    assert!(pose.apply(arr(*c1)).distance(arr(*c2)) < 1e-6);
                    assert_close(*m1, *m2, 1e-6, "major");
                    assert_close(*n1, *n2, 1e-6, "minor");
                }
                (s, t) => panic!("kind changed: {s:?} vs {t:?}"),
            }
        }
    }

    #[test]
    fn rigid_transform_moves_features() {
        let pose = Pose::new(
            DQuat::from_axis_angle(DVec3::new(1.0, 2.0, -0.5).normalize(), 0.9),
            DVec3::new(30.0, -12.0, 7.0),
        );
        for mesh in [
            hex_nut(24, 0, None, 4.2),
            cylinder(32, 5.0, 12.0),
            cone(32, 5.0, 12.0),
            torus(24, 8.0, 2.0),
            sphere(24, 4.0),
            cuboid(3.0, 4.0, 5.0),
            screw(32, 5, 1.5, 3.5, 4.0),
            iso_screw(48, 0.9),
            iso_nut(48, 0.9),
            washer(48),
        ] {
            assert_moved(&fit(&mesh), &fit(&mesh.transformed(&pose)), &pose);
        }
    }

    #[test]
    fn deterministic() {
        let mesh = hex_nut(24, 4, Some((1.5, 3.5, 4.0)), 0.0);
        assert_eq!(fit(&mesh), fit(&mesh));
    }

    #[test]
    fn ids_are_numbered_by_descending_area() {
        let f = fit(&cuboid(10.0, 20.0, 30.0));
        let ids: Vec<&str> = f.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "plane_0", "plane_1", "plane_2", "plane_3", "plane_4", "plane_5"
            ]
        );
        assert!(f.windows(2).all(|w| w[0].area >= w[1].area - 1e-9));
    }

    #[test]
    fn free_form_regions_are_left_out() {
        let mesh = bumpy_sheet(40);
        let covered: usize = fit(&mesh).iter().map(|f| f.triangles.len()).sum();
        assert!(covered < mesh.triangles.len() / 2, "covered {covered}");
    }

    #[test]
    fn large_free_form_mesh_is_fast() {
        let mesh = bumpy_sheet(if cfg!(debug_assertions) { 100 } else { 316 });
        let start = std::time::Instant::now();
        let f = fit(&mesh);
        eprintln!(
            "{} free-form triangles: {:?}, {} features",
            mesh.triangles.len(),
            start.elapsed(),
            f.len()
        );
    }

    #[test]
    fn large_mesh_is_fast() {
        let mesh = tube(50_000, 4.0, 8.0, 10.0);
        assert!(mesh.triangles.len() > 190_000);
        let start = std::time::Instant::now();
        let f = fit(&mesh);
        eprintln!("200k triangles: {:?}", start.elapsed());
        assert_eq!(f.len(), 4);
    }

    #[test]
    fn tangent_blend_is_split_into_planes_and_cylinders() {
        let f = fit(&stadium(16, 3.0, 5.0, 4.0));
        let cyl = of_kind(&f, "cylinder");
        assert_eq!(cyl.len(), 2, "{f:#?}");
        for c in cyl {
            let (_, a, r, side, _) = cyl_params(c);
            assert_close(r, 3.0, 1e-6, "radius");
            assert!(parallel(a, [0.0, 0.0, 1.0]));
            assert_eq!(side, Side::Outward);
        }
        // Two caps and the two flats.
        assert_eq!(of_kind(&f, "plane").len(), 4, "{f:#?}");
        let covered: usize = f.iter().map(|x| x.triangles.len()).sum();
        assert_eq!(covered, stadium(16, 3.0, 5.0, 4.0).triangles.len());
    }

    #[test]
    fn open_ribbon_keeps_its_winding() {
        // A screw without end caps: not a closed solid.
        let mut mesh = screw(32, 6, 1.5, 3.5, 4.0);
        mesh.triangles.retain(|t| {
            let z = |i: u32| mesh.vertices[i as usize].z;
            t.iter()
                .any(|&i| z(i) > 0.0123 + 1e-9 && z(i) < 0.0123 + 6.0 * 1.5 - 1e-9)
        });
        let f = fit(&mesh);
        let th = f
            .iter()
            .find_map(|x| match &x.surface {
                Surface::Cylinder {
                    side,
                    thread: Some(_),
                    ..
                } => Some(*side),
                _ => None,
            })
            .expect("thread");
        assert_eq!(th, Side::Outward);
    }

    #[test]
    fn beam_fixture() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/requirements/mounting/beam.stl"
        ))
        .unwrap();
        let mesh = Mesh::from_binary_stl(&bytes).unwrap();
        let f = fit(&mesh);
        for x in &f {
            eprintln!(
                "{} area {:.2} tris {} rms {:.2e} {:?}",
                x.id,
                x.area,
                x.triangles.len(),
                x.rms_error,
                x.surface
            );
        }
        assert!(!of_kind(&f, "plane").is_empty());
    }

    // -- ISO metric fasteners ---------------------------------------------

    fn thread_params(f: &Feature) -> (DVec3, DVec3, f64, Thread) {
        let (p, a, r, _, th) = cyl_params(f);
        (arr(p), arr(a), r, th.expect("thread"))
    }

    fn the_thread(f: &[Feature]) -> &Feature {
        let t: Vec<_> = of_kind(f, "cylinder")
            .into_iter()
            .filter(|x| cyl_params(x).4.is_some())
            .collect();
        assert_eq!(t.len(), 1, "{f:#?}");
        t[0]
    }

    fn planes_facing(f: &[Feature], n: DVec3) -> Vec<&Feature> {
        of_kind(f, "plane")
            .into_iter()
            .filter(|x| match &x.surface {
                Surface::Plane { normal, .. } => arr(*normal).dot(n) > 0.999,
                _ => false,
            })
            .collect()
    }

    /// Axial position (mod the pitch) where the thread's helix crosses the
    /// half-plane spanned by its axis and `dir`, by the doc-comment rule.
    fn crossing(f: &Feature, dir: DVec3) -> f64 {
        let (p, a, _, th) = thread_params(f);
        let (pitch, hand, phase) = (th.pitch.unwrap(), th.hand.unwrap(), th.phase.unwrap());
        let r = arr(phase.reference);
        assert!(r.dot(a).abs() < 1e-3 && (r.length() - 1.0).abs() < 1e-9);
        let theta = dir.dot(a.cross(r)).atan2(dir.dot(r));
        let h = if hand == Hand::Right { 1.0 } else { -1.0 };
        (p.dot(a) + phase.offset + h * pitch * theta / std::f64::consts::TAU).rem_euclid(pitch)
    }

    /// Signed difference of two positions modulo `pitch`, in `[-pitch/2, pitch/2)`.
    fn wrap_diff(a: f64, b: f64, pitch: f64) -> f64 {
        (a - b + pitch / 2.0).rem_euclid(pitch) - pitch / 2.0
    }

    #[test]
    fn iso_screw_is_recovered() {
        let mesh = iso_screw(48, 0.7);
        let f = fit(&mesh);
        let thread = the_thread(&f);
        let (_, a, r, th) = thread_params(thread);
        assert!(a.dot(DVec3::Z) > 0.999);
        assert_eq!(cyl_params(thread).3, Side::Outward);
        assert_close(th.major_radius, 4.0, 0.02, "major");
        assert_close(th.minor_radius, 3.2332, 0.02, "minor");
        assert_close(th.pitch.unwrap(), 1.25, 0.005, "pitch");
        assert_close(r, th.major_radius, 1e-12, "radius is major");
        assert_eq!(th.hand, Some(Hand::Right));
        assert!(th.phase.is_some());
        // Chamfer cone: 45 degrees about the same axis, outward.
        let cones = of_kind(&f, "cone");
        assert_eq!(cones.len(), 1, "{f:#?}");
        match &cones[0].surface {
            Surface::Cone {
                axis,
                half_angle,
                side,
                ..
            } => {
                assert_close(*half_angle, PI / 4.0, 0.03, "chamfer angle");
                assert!(parallel(*axis, [0.0, 0.0, 1.0]));
                assert_eq!(*side, Side::Outward);
            }
            s => panic!("{s:?}"),
        }
        // Head underside, head top, tip face, six hex flats.
        let z1 = 0.0123 + M8_SCREW_LENGTH;
        let under = planes_facing(&f, DVec3::NEG_Z);
        assert_eq!(under.len(), 2, "{f:#?}");
        let heights: Vec<f64> = under
            .iter()
            .map(|x| match &x.surface {
                Surface::Plane { point, .. } => point[2],
                _ => unreachable!(),
            })
            .collect();
        assert!(
            heights.iter().any(|z| (z - z1).abs() < 1e-6),
            "underside {heights:?}"
        );
        assert!(
            heights.iter().any(|z| (z - 0.0123).abs() < 1e-6),
            "tip face {heights:?}"
        );
        let top = planes_facing(&f, DVec3::Z);
        assert_eq!(top.len(), 1);
        match &top[0].surface {
            Surface::Plane { point, .. } => {
                assert_close(point[2], z1 + M8_HEAD_HEIGHT, 1e-6, "head top")
            }
            _ => unreachable!(),
        }
        assert_eq!(of_kind(&f, "plane").len(), 9, "{f:#?}");
        assert_eq!(of_kind(&f, "cylinder").len(), 1);
    }

    #[test]
    fn iso_nut_is_recovered() {
        let f = fit(&iso_nut(48, 0.7));
        let thread = the_thread(&f);
        let (_, a, r, th) = thread_params(thread);
        assert!(a.dot(DVec3::Z) > 0.999);
        assert_eq!(cyl_params(thread).3, Side::Inward);
        assert_close(r, th.minor_radius, 1e-12, "radius is minor");
        assert_close(th.minor_radius, M8_NUT_MINOR_R, 0.02, "minor");
        assert_close(th.major_radius, M8_MAJOR_R + M8_CLEARANCE, 0.02, "major");
        assert_close(th.pitch.unwrap(), 1.25, 0.005, "pitch");
        assert_eq!(th.hand, Some(Hand::Right));
        assert!(th.phase.is_some());
        let cones = of_kind(&f, "cone");
        assert_eq!(cones.len(), 2, "{f:#?}");
        for c in cones {
            match &c.surface {
                Surface::Cone {
                    half_angle, side, ..
                } => {
                    assert_close(*half_angle, 60f64.to_radians(), 0.03, "countersink");
                    assert_eq!(*side, Side::Inward);
                }
                s => panic!("{s:?}"),
            }
        }
        // Two end faces and six hex flats.
        assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
        assert_eq!(planes_facing(&f, DVec3::Z).len(), 1);
        assert_eq!(planes_facing(&f, DVec3::NEG_Z).len(), 1);
        assert_eq!(of_kind(&f, "cylinder").len(), 1);
    }

    #[test]
    fn washer_is_recovered() {
        let f = fit(&washer(96));
        assert_eq!(f.len(), 4, "{f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 2);
        let mut c: Vec<(f64, Side)> = of_kind(&f, "cylinder")
            .iter()
            .map(|x| {
                let (_, _, r, s, t) = cyl_params(x);
                assert!(t.is_none());
                (r, s)
            })
            .collect();
        c.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_close(c[0].0, 4.2, 1e-6, "ID");
        assert_eq!(c[0].1, Side::Inward);
        assert_close(c[1].0, 8.0, 1e-6, "OD");
        assert_eq!(c[1].1, Side::Outward);
    }

    #[test]
    fn meshed_screw_and_nut_agree_in_phase() {
        let phase = 2.1;
        let screw = fit(&iso_screw(48, phase));
        let nut = fit(&iso_nut(48, phase));
        let (s, n) = (the_thread(&screw), the_thread(&nut));
        let pitch = thread_params(s).3.pitch.unwrap();
        for k in 0..8 {
            let ang = k as f64 * 0.8;
            let dir = DVec3::new(ang.cos(), ang.sin(), 0.0);
            let d = wrap_diff(crossing(s, dir), crossing(n, dir), pitch);
            assert!(d.abs() < 0.04, "angle {ang}: {d}");
        }
        // The nut turned by 1 rad with no advance: the crossings differ by
        // that turn's share of the pitch.
        let turn = 1.0;
        let turned = fit(&rotate_z(&iso_nut(48, phase), turn));
        let t = the_thread(&turned);
        let expect = -pitch * turn / std::f64::consts::TAU;
        for k in 0..8 {
            let ang = k as f64 * 0.8;
            let dir = DVec3::new(ang.cos(), ang.sin(), 0.0);
            let d = wrap_diff(crossing(t, dir), crossing(s, dir), pitch);
            assert!(
                wrap_diff(d, expect, pitch).abs() < 0.04,
                "angle {ang}: {d} vs {expect}"
            );
        }
        // A phase set differently in the generator moves the crossing too.
        let other = fit(&iso_nut(48, phase + 1.0));
        let d = wrap_diff(
            crossing(the_thread(&other), DVec3::X),
            crossing(n, DVec3::X),
            pitch,
        );
        assert_close(d, -pitch / std::f64::consts::TAU, 0.04, "generator phase");
    }

    #[test]
    fn hand_flips_under_mirroring() {
        let right = iso_screw(48, 0.3);
        let left = mirror_y(&right);
        let (fr, fl) = (fit(&right), fit(&left));
        let (tr, tl) = (
            thread_params(the_thread(&fr)).3,
            thread_params(the_thread(&fl)).3,
        );
        assert_eq!(tr.hand, Some(Hand::Right));
        assert_eq!(tl.hand, Some(Hand::Left));
        assert_close(tr.pitch.unwrap(), tl.pitch.unwrap(), 1e-3, "pitch");
        assert!(tl.phase.is_some());
        let nut = fit(&mirror_y(&iso_nut(48, 0.3)));
        assert_eq!(thread_params(the_thread(&nut)).3.hand, Some(Hand::Left));
        // The simple sawtooth thread too.
        let saw = fit(&mirror_y(&screw(32, 6, 1.5, 3.5, 4.0)));
        assert_eq!(thread_params(the_thread(&saw)).3.hand, Some(Hand::Left));
    }

    #[test]
    fn thread_phase_follows_rigid_transforms() {
        let pose = Pose::new(
            DQuat::from_axis_angle(DVec3::new(0.3, -1.0, 0.8).normalize(), 2.3),
            DVec3::new(-12.0, 40.0, 5.0),
        );
        for mesh in [
            iso_screw(48, 0.4),
            iso_nut(48, 0.4),
            mirror_y(&iso_screw(48, 0.4)),
        ] {
            let (a, b) = (fit(&mesh), fit(&mesh.transformed(&pose)));
            let (ta, tb) = (the_thread(&a), the_thread(&b));
            let ((pa, aa, ra, tha), (pb, ab, _, thb)) = (thread_params(ta), thread_params(tb));
            assert_eq!(tha.hand, thb.hand);
            let (qa, qb) = (tha.phase.unwrap(), thb.phase.unwrap());
            let pitch = tha.pitch.unwrap();
            // The reference moves with the mesh.
            assert!(
                pose.apply_vector(arr(qa.reference))
                    .distance(arr(qb.reference))
                    < 1e-3
            );
            // The crest point where the helix crosses the half-plane.
            let point =
                |p: DVec3, a: DVec3, ph: ThreadPhase| p + a * ph.offset + arr(ph.reference) * ra;
            let moved = pose.apply(point(pa, aa, qa));
            let d = moved - point(pb, ab, qb);
            assert!(wrap_diff(d.dot(ab), 0.0, pitch).abs() < 0.02, "axial {d:?}");
            assert!((d - ab * d.dot(ab)).length() < 0.02, "radial {d:?}");
        }
    }
}
