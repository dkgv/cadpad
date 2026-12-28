//! Exact measurements on posed triangle meshes: minimum clearance, overlap
//! and contact area, plus a [`PoseScorer`] for the mate solver.
//!
//! An imported STL is a hollow surface shell, so a BRep volume check sees
//! nothing. Everything here works on the triangles instead.
//!
//! # Conventions
//!
//! * A [`Pose`] moves a mesh from its own coordinates into a common frame.
//!   Queries take one pose per mesh and work in B's local frame internally.
//! * **Tolerance.** `eps = 1e-6 * max(diagonal of A's box, diagonal of B's
//!   box)`, with a floor of `1e-12` mm. It is deterministic, scale-aware,
//!   above `f32` STL rounding after a rigid motion, yet far below any real
//!   clearance. A triangle pair counts as *crossing* only when each triangle
//!   has vertices more than `eps` on both sides of the other's plane and the
//!   two intersection segments overlap. Coplanar faces, edge-on-face and
//!   vertex-on-face contact therefore read as touching. A vertex counts as
//!   *inside* the other mesh only when it is more than `eps` below its
//!   surface.
//! * **Closedness.** A mesh is *closed* when every undirected edge is shared
//!   by exactly two triangles of each body on it and the triangles can be oriented consistently
//!   (no Moebius strips). [`PreparedMesh::new`] orients each connected
//!   component by flood fill and flips it so its signed volume is positive
//!   (outward normals), so inconsistent winding in the input is harmless.
//!   Closed bodies that touch along a shared edge (four triangles on it) are
//!   split apart and stay closed; a point is inside when any body holds it.
//!   Nested shells (an inner cavity as a separate component) are not
//!   supported: every component is treated as solid.
//! * Inside/outside uses parry's pseudo-normal test on the oriented mesh
//!   (exact for closed manifold meshes; no ray casting, no special cases on
//!   edges or vertices).
use super::types::{Clearance, Mesh, Overlap, Pose, PoseScorer};
use glam::DVec3;
use parry3d_f64::{
    bounding_volume::Aabb,
    math::Pose as ParryPose,
    query::{self, ClosestPoints, PointQuery},
    shape::{TriMesh, TriMeshFlags, Triangle},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MeasureError {
    #[error("mesh has no triangles")]
    EmptyMesh,
    #[error(
        "mesh {which} is not a closed, orientable surface ({open_edges} open or non-manifold edges); inside tests are not trustworthy"
    )]
    NotClosed {
        /// `"a"` or `"b"`.
        which: &'static str,
        open_edges: usize,
    },
    #[error("invalid mesh: {0}")]
    InvalidMesh(String),
    #[error("distance query failed")]
    QueryFailed,
}

/// A mesh prepared once for repeated queries: oriented triangles, BVH,
/// pseudo-normals and closedness information.
pub struct PreparedMesh {
    tri: TriMesh,
    closed: bool,
    open_edges: usize,
    aabb: Aabb,
    diagonal: f64,
    /// One vertex of every connected component of the surface: components
    /// that do not touch are each wholly inside or outside another closed
    /// surface, so one vertex per component decides nesting.
    seeds: Vec<u32>,
    /// The bodies of a mesh whose bodies share edges, empty for any other.
    /// Where two bodies meet, their walls coincide and face opposite ways, so
    /// the nearest triangle of the whole mesh cannot tell inside from outside.
    bodies: Vec<TriMesh>,
}

/// Give every body its own vertices, where bodies are the sets of triangles
/// connected across edges with exactly two triangles. Returns the mesh and
/// the body of each triangle.
fn split_bodies(mesh: &Mesh) -> (Mesh, Vec<usize>) {
    let mut by_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (t, tri) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            by_edge.entry((a.min(b), a.max(b))).or_default().push(t);
        }
    }
    let mut body = vec![usize::MAX; mesh.triangles.len()];
    let mut count = 0;
    let mut stack = Vec::new();
    for start in 0..body.len() {
        if body[start] != usize::MAX {
            continue;
        }
        body[start] = count;
        stack.push(start);
        while let Some(t) = stack.pop() {
            let tri = mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let users = &by_edge[&(a.min(b), a.max(b))];
                if users.len() != 2 {
                    continue;
                }
                for &u in users {
                    if body[u] == usize::MAX {
                        body[u] = count;
                        stack.push(u);
                    }
                }
            }
        }
        count += 1;
    }
    let mut split = Mesh::default();
    let mut ids: HashMap<(usize, u32), u32> = HashMap::new();
    for (tri, &body) in mesh.triangles.iter().zip(&body) {
        split.triangles.push(tri.map(|i| {
            *ids.entry((body, i)).or_insert_with(|| {
                split.vertices.push(mesh.vertices[i as usize]);
                split.vertices.len() as u32 - 1
            })
        }));
    }
    (split, body)
}

/// One vertex of each connected component of the triangles.
fn component_seeds(vertex_count: usize, triangles: &[[u32; 3]]) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..vertex_count as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }
    for t in triangles {
        for k in 1..3 {
            let (a, b) = (find(&mut parent, t[0]), find(&mut parent, t[k]));
            if a != b {
                parent[a.max(b) as usize] = a.min(b);
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut seeds = Vec::new();
    for t in triangles {
        let root = find(&mut parent, t[0]);
        if seen.insert(root) {
            seeds.push(t[0]);
        }
    }
    seeds
}

impl PreparedMesh {
    pub fn new(mesh: &Mesh) -> Result<Self, MeasureError> {
        if mesh.triangles.is_empty() || mesh.vertices.is_empty() {
            return Err(MeasureError::EmptyMesh);
        }
        if mesh.vertices.iter().any(|v| !v.is_finite()) {
            return Err(MeasureError::InvalidMesh("non-finite vertex".into()));
        }
        let count = mesh.vertices.len() as u32;
        if mesh.triangles.iter().flatten().any(|&i| i >= count) {
            return Err(MeasureError::InvalidMesh(
                "triangle index out of range".into(),
            ));
        }
        let build = |vertices: Vec<DVec3>, triangles: Vec<[u32; 3]>| {
            TriMesh::with_flags(vertices, triangles, TriMeshFlags::ORIENTED)
                .map_err(|e| MeasureError::InvalidMesh(format!("{e:?}")))
        };
        let (mut triangles, mut open_edges, mut orientable) = orient(mesh);
        let mut vertices = mesh.vertices.clone();
        let mut bodies = Vec::new();
        if open_edges > 0 {
            let (split, body) = split_bodies(mesh);
            let (oriented, open, consistent) = orient(&split);
            if open == 0 && consistent {
                let mut parts = vec![Mesh::default(); body.iter().max().map_or(0, |b| b + 1)];
                let mut ids = vec![u32::MAX; split.vertices.len()];
                for (tri, &body) in oriented.iter().zip(&body) {
                    let part = &mut parts[body];
                    part.triangles.push(tri.map(|i| {
                        let id = &mut ids[i as usize];
                        if *id == u32::MAX {
                            *id = part.vertices.len() as u32;
                            part.vertices.push(split.vertices[i as usize]);
                        }
                        *id
                    }));
                }
                for part in parts {
                    bodies.push(build(part.vertices, part.triangles)?);
                }
                (vertices, triangles) = (split.vertices, oriented);
                (open_edges, orientable) = (0, true);
            }
        }
        let seeds = component_seeds(vertices.len(), &triangles);
        let tri = build(vertices, triangles)?;
        let aabb = tri.local_aabb();
        let diagonal = (aabb.maxs - aabb.mins).length();
        Ok(Self {
            tri,
            closed: open_edges == 0 && orientable,
            open_edges,
            aabb,
            diagonal,
            seeds,
            bodies,
        })
    }

    /// Whether `p`, whose nearest surface point is `projection`, lies inside.
    fn holds(&self, p: DVec3, projection: &query::PointProjection) -> bool {
        if self.bodies.is_empty() {
            return projection.is_inside;
        }
        self.bodies.iter().any(|body| {
            point_in_box(&body.local_aabb(), p, 0.0)
                && body.project_local_point(p, false).is_inside
        })
    }

    /// Every edge is shared by exactly two triangles of each body on it and
    /// the surface is orientable.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn triangle_count(&self) -> usize {
        self.tri.num_triangles()
    }

    fn require_closed(&self, which: &'static str) -> Result<(), MeasureError> {
        if self.closed {
            Ok(())
        } else {
            Err(MeasureError::NotClosed {
                which,
                open_edges: self.open_edges,
            })
        }
    }

    fn corners_in(&self, index: usize, to: &Pose) -> [DVec3; 3] {
        self.tri.indices()[index].map(|i| to.apply(self.tri.vertices()[i as usize]))
    }
}

/// Orient triangles consistently. Returns `(triangles, bad edge count,
/// orientable)`. Edges with other than two triangles are not used for
/// orientation, so open meshes are oriented as far as possible.
fn orient(mesh: &Mesh) -> (Vec<[u32; 3]>, usize, bool) {
    let n = mesh.triangles.len();
    // (low, high, triangle, winding runs low->high)
    let mut edges: Vec<(u32, u32, u32, bool)> = Vec::with_capacity(n * 3);
    for (t, tri) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            edges.push((a.min(b), a.max(b), t as u32, a < b));
        }
    }
    edges.sort_unstable();
    // neighbour lists: (other triangle, flipping one forces flipping the other)
    let mut adjacency: Vec<Vec<(u32, bool)>> = vec![Vec::new(); n];
    let mut bad = 0;
    let mut i = 0;
    while i < edges.len() {
        let mut j = i;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        if j - i == 2 && edges[i].0 != edges[i].1 && edges[i].2 != edges[i + 1].2 {
            let (x, y) = (edges[i], edges[i + 1]);
            // Consistent neighbours traverse a shared edge in opposite directions.
            let same = x.3 == y.3;
            adjacency[x.2 as usize].push((y.2, same));
            adjacency[y.2 as usize].push((x.2, same));
        } else {
            bad += 1;
        }
        i = j;
    }
    let mut flip: Vec<Option<bool>> = vec![None; n];
    let mut orientable = true;
    let mut order: Vec<u32> = Vec::new();
    for start in 0..n {
        if flip[start].is_some() {
            continue;
        }
        flip[start] = Some(false);
        let from = order.len();
        order.push(start as u32);
        let mut head = from;
        while head < order.len() {
            let t = order[head] as usize;
            head += 1;
            let f = flip[t].unwrap_or(false);
            for &(u, relation) in &adjacency[t] {
                let want = f ^ relation;
                match flip[u as usize] {
                    None => {
                        flip[u as usize] = Some(want);
                        order.push(u);
                    }
                    Some(have) if have != want => orientable = false,
                    Some(_) => {}
                }
            }
        }
        // Outward normals: positive signed volume.
        let origin = mesh.vertices[mesh.triangles[start][0] as usize];
        let volume: f64 = order[from..]
            .iter()
            .map(|&t| {
                let [a, b, c] =
                    mesh.triangles[t as usize].map(|v| mesh.vertices[v as usize] - origin);
                let sign = if flip[t as usize] == Some(true) {
                    -1.0
                } else {
                    1.0
                };
                sign * a.dot(b.cross(c))
            })
            .sum();
        if volume < 0.0 {
            for &t in &order[from..] {
                flip[t as usize] = Some(flip[t as usize] != Some(true));
            }
        }
    }
    let triangles = mesh
        .triangles
        .iter()
        .zip(&flip)
        .map(|(t, f)| {
            if *f == Some(true) {
                [t[0], t[2], t[1]]
            } else {
                *t
            }
        })
        .collect();
    (triangles, bad, orientable)
}

fn tolerance(a: &PreparedMesh, b: &PreparedMesh) -> f64 {
    (1e-6 * a.diagonal.max(b.diagonal)).max(1e-12)
}

fn parry_pose(p: &Pose) -> ParryPose {
    ParryPose {
        translation: p.offset(),
        rotation: p.quat(),
    }
}

/// Transform taking A-local coordinates into B-local coordinates.
fn relative(pose_a: &Pose, pose_b: &Pose) -> Pose {
    pose_b.inverse().then_after(pose_a)
}

fn point_in_box(aabb: &Aabb, p: DVec3, margin: f64) -> bool {
    p.cmpge(aabb.mins - DVec3::splat(margin)).all()
        && p.cmple(aabb.maxs + DVec3::splat(margin)).all()
}

fn boxes_meet(a: &Aabb, b: &Aabb, margin: f64) -> bool {
    a.mins.cmple(b.maxs + DVec3::splat(margin)).all()
        && b.mins.cmple(a.maxs + DVec3::splat(margin)).all()
}

/// Box of A in B-local space.
fn moved_box(a: &PreparedMesh, rel: &Pose) -> Aabb {
    a.aabb.transform_by(&parry_pose(rel))
}

/// Portion of A's posed bounds that lies within B's bounds, expressed in
/// A-local space for querying A's BVH.
fn local_overlap_box(a: &PreparedMesh, b: &PreparedMesh, rel: &Pose, margin: f64) -> Aabb {
    let a_in_b = moved_box(a, rel);
    let pad = DVec3::splat(margin);
    let overlap_b = Aabb::new(
        a_in_b.mins.max(b.aabb.mins) - pad,
        a_in_b.maxs.min(b.aabb.maxs) + pad,
    );
    overlap_b.transform_by(&parry_pose(&rel.inverse()))
}

/// Signed distances of `t`'s corners to the plane of `u`, and `u`'s unit
/// normal; `None` if `u` is degenerate.
fn plane_distances(t: &[DVec3; 3], u: &[DVec3; 3]) -> Option<([f64; 3], DVec3)> {
    let n = (u[1] - u[0]).cross(u[2] - u[0]);
    let len = n.length();
    if len < 1e-300 {
        return None;
    }
    let n = n / len;
    Some((t.map(|p| n.dot(p - u[0])), n))
}

fn straddles(d: &[f64; 3], eps: f64) -> bool {
    d.iter().cloned().fold(f64::INFINITY, f64::min) < -eps
        && d.iter().cloned().fold(f64::NEG_INFINITY, f64::max) > eps
}

/// Interval of the triangle's intersection with a plane, projected on `dir`.
fn interval(t: &[DVec3; 3], d: &[f64; 3], dir: DVec3) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut add = |s: f64| {
        lo = lo.min(s);
        hi = hi.max(s);
    };
    for i in 0..3 {
        if d[i] == 0.0 {
            add(dir.dot(t[i]));
        }
        let j = (i + 1) % 3;
        if (d[i] < 0.0 && d[j] > 0.0) || (d[i] > 0.0 && d[j] < 0.0) {
            let s = d[i] / (d[i] - d[j]);
            add(dir.dot(t[i] + (t[j] - t[i]) * s));
        }
    }
    (lo, hi)
}

struct Crossing {
    /// The smaller of how far `t` reaches behind `u`'s plane and how far `u`
    /// reaches behind `t`'s plane (outward normals: behind = inside).
    depth: f64,
    /// Midpoint of the common segment, on both surfaces.
    point: DVec3,
}

/// Whether triangles `t` and `u` cross (see the module docs).
fn crossing(t: &[DVec3; 3], u: &[DVec3; 3], eps: f64) -> Option<Crossing> {
    let (dt, nu) = plane_distances(t, u)?;
    if !straddles(&dt, eps) {
        return None;
    }
    let (du, nt) = plane_distances(u, t)?;
    if !straddles(&du, eps) {
        return None;
    }
    let dir = nt.cross(nu);
    let norm2 = dir.length_squared();
    if norm2 < 1e-300 {
        return None;
    }
    let unit = dir / norm2.sqrt();
    let (a0, a1) = interval(t, &dt, unit);
    let (b0, b1) = interval(u, &du, unit);
    let (lo, hi) = (a0.max(b0), a1.min(b1));
    // Segments that meet in a point (or within `eps`) only touch.
    if hi - lo <= eps {
        return None;
    }
    // A point on the intersection line of the two planes.
    let (h1, h2) = (nt.dot(t[0]), nu.dot(u[0]));
    let origin = (nu.cross(dir) * h1 + dir.cross(nt) * h2) / norm2;
    let point = origin + unit * ((lo + hi) / 2.0 - unit.dot(origin));
    let behind = |d: &[f64; 3]| d.iter().map(|x| (-x).max(0.0)).fold(0.0, f64::max);
    Some(Crossing {
        depth: behind(&dt).min(behind(&du)),
        point,
    })
}

/// Visit every crossing triangle pair, A in B-local space. `visit` returns
/// `false` to stop early.
fn each_crossing(
    a: &PreparedMesh,
    b: &PreparedMesh,
    rel: &Pose,
    eps: f64,
    mut visit: impl FnMut(Crossing) -> bool,
    cancelled: &dyn Fn() -> bool,
) {
    if !boxes_meet(&moved_box(a, rel), &b.aabb, eps) {
        return;
    }
    let pad = DVec3::splat(eps);
    for ia in 0..a.tri.num_triangles() {
        if ia % 256 == 0 && cancelled() {
            return;
        }
        let corners = a.corners_in(ia, rel);
        let bounds = Aabb::new(
            corners[0].min(corners[1]).min(corners[2]) - pad,
            corners[0].max(corners[1]).max(corners[2]) + pad,
        );
        if !boxes_meet(&bounds, &b.aabb, 0.0) {
            continue;
        }
        for ib in b.tri.bvh().intersect_aabb(&bounds) {
            let u = b.tri.triangle(ib);
            let found = crossing(&corners, &[u.a, u.b, u.c], eps);
            if found.is_some_and(|f| !visit(f)) {
                return;
            }
        }
    }
}

/// How deep `p` lies inside `b` (distance to its surface; 0 if not more than
/// `eps` inside) and whether it is on `b`'s surface within `eps`.
fn probe(b: &PreparedMesh, p: DVec3, eps: f64) -> (f64, bool) {
    if !point_in_box(&b.aabb, p, eps) {
        return (0.0, false);
    }
    let projection = b.tri.project_local_point(p, false);
    let distance = (p - projection.point).length();
    let depth = if distance > eps && b.holds(p, &projection) {
        distance
    } else {
        0.0
    };
    (depth, distance <= eps)
}

/// Deepest sample of `a` below the surface of `b`, 0 when none lies more
/// than `eps` inside. Samples are the vertices and the centroid of every
/// triangle; a centroid that lies on `b`'s surface is also tried nudged
/// `10 eps` into `a` along the inward normal. Vertices alone would miss
/// overlaps whose surfaces only touch or coincide (a box slid half over an
/// identical box has every vertex on the other's surface), and the nudge
/// catches fully coincident surfaces. Meaningful when `b` is closed (for an
/// open `b` the sign comes from the nearest surface normal, which is right
/// away from the holes). For coincident surfaces the depth is only a lower
/// bound.
fn deepest_inside(
    a: &PreparedMesh,
    b: &PreparedMesh,
    rel: &Pose,
    eps: f64,
    cancelled: &dyn Fn() -> bool,
    stop_above: f64,
) -> f64 {
    let mut deepest = 0.0f64;
    for (i, v) in a.tri.vertices().iter().enumerate() {
        if i % 256 == 0 && cancelled() {
            return deepest;
        }
        deepest = deepest.max(probe(b, rel.apply(*v), eps).0);
        if deepest > stop_above {
            return deepest;
        }
    }
    for ia in 0..a.tri.num_triangles() {
        if ia % 256 == 0 && cancelled() {
            return deepest;
        }
        let c = a.corners_in(ia, rel);
        deepest = deepest.max(centroid_inside(b, &c, eps));
    }
    deepest
}

fn centroid_inside(b: &PreparedMesh, c: &[DVec3; 3], eps: f64) -> f64 {
    let centroid = (c[0] + c[1] + c[2]) / 3.0;
    let (depth, on_surface) = probe(b, centroid, eps);
    if on_surface {
        // Oriented outward, so the inward normal is minus the cross product.
        let normal = (c[1] - c[0]).cross(c[2] - c[0]);
        if let Some(unit) = normal.try_normalize() {
            return depth.max(probe(b, centroid - unit * (10.0 * eps), eps).0);
        }
    }
    depth
}

fn any_vertex_inside(a: &PreparedMesh, b: &PreparedMesh, rel: &Pose, eps: f64) -> Option<DVec3> {
    a.tri.vertices().iter().find_map(|v| {
        let p = rel.apply(*v);
        if !point_in_box(&b.aabb, p, 0.0) {
            return None;
        }
        let projection = b.tri.project_local_point(p, false);
        ((p - projection.point).length() > eps && b.holds(p, &projection)).then_some(p)
    })
}

/// The pair `(vertex of A in B-local space, nearest point on B)` with the
/// smallest distance, over A's vertices.
fn nearest_vertex(a: &PreparedMesh, b: &PreparedMesh, rel: &Pose) -> Option<(DVec3, DVec3)> {
    let mut best: Option<(f64, DVec3, DVec3)> = None;
    for v in a.tri.vertices() {
        let p = rel.apply(*v);
        let q = b.tri.project_local_point(p, false).point;
        let d = (p - q).length();
        if best.is_none_or(|(bd, _, _)| d < bd) {
            best = Some((d, p, q));
        }
    }
    best.map(|(_, p, q)| (p, q))
}

/// Exact minimum distance between the two posed meshes, with witness points
/// in the common frame. 0 when they touch or overlap, including when one lies
/// inside the other (that last check needs the enclosing mesh to be closed;
/// otherwise the answer is the surface distance). When the distance is 0 both
/// witness points are the same point on both surfaces (or inside, for
/// containment).
pub fn min_clearance(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
) -> Result<Clearance, MeasureError> {
    let eps = tolerance(a, b);
    let rel_ab = relative(pose_a, pose_b); // A-local -> B-local
    let result = query::closest_points(
        &parry_pose(pose_a),
        &a.tri,
        &parry_pose(pose_b),
        &b.tri,
        1e30,
    )
    .map_err(|_| MeasureError::QueryFailed)?;
    let meet = |p: DVec3| Clearance {
        distance: 0.0,
        point_a: p.to_array(),
        point_b: p.to_array(),
    };
    // Surface distance, if the surfaces are apart.
    let surface = match result {
        ClosestPoints::WithinMargin(pa, pb) => {
            let (ca, cb) = (pa, pb); // already in the common frame
            let distance = (ca - cb).length();
            if distance <= eps {
                return Ok(meet((ca + cb) / 2.0));
            }
            Clearance {
                distance,
                point_a: ca.to_array(),
                point_b: cb.to_array(),
            }
        }
        ClosestPoints::Intersecting => {
            let mut point = None;
            each_crossing(
                a,
                b,
                &rel_ab,
                eps,
                |found| {
                    point = Some(found.point);
                    false
                },
                &|| false,
            );
            let point = point
                .or_else(|| nearest_vertex(a, b, &rel_ab).map(|(p, q)| (p + q) / 2.0))
                .unwrap_or_else(|| b.aabb.center());
            return Ok(meet(pose_b.apply(point)));
        }
        ClosestPoints::Disjoint => return Err(MeasureError::QueryFailed),
    };
    // Apart surfaces can still be nested.
    let in_b = b.closed.then(|| any_vertex_inside(a, b, &rel_ab, eps));
    if let Some(Some(p)) = in_b {
        return Ok(meet(pose_b.apply(p)));
    }
    let in_a = a
        .closed
        .then(|| any_vertex_inside(b, a, &relative(pose_b, pose_a), eps));
    if let Some(Some(p)) = in_a {
        return Ok(meet(pose_a.apply(p)));
    }
    Ok(surface)
}

/// Overlap of two posed closed meshes: `surfaces_cross` (exact
/// triangle-triangle tests behind a BVH), `contained` (no crossing but a
/// vertex strictly inside the other mesh) and `depth` (the deepest vertex of
/// either mesh inside the other; when surfaces cross but no vertex is
/// inside, as with two crossing bars, the largest local per-triangle-pair
/// estimate is used instead, which can overestimate). `volume` is `None`:
/// it is not computed.
///
/// Returns [`MeasureError::NotClosed`] when either mesh is open: an open
/// mesh has no inside, so "no overlap" could be false. Use
/// [`min_clearance`] or [`contact_area`] for those.
pub fn overlap(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
) -> Result<Overlap, MeasureError> {
    a.require_closed("a")?;
    b.require_closed("b")?;
    Ok(overlap_unchecked(a, pose_a, b, pose_b))
}

/// Whether every corner of `t` lies more than `eps` to one side of the plane
/// of `u` (a degenerate `u` has no plane and rejects nothing).
fn clear_of_plane(t: &[DVec3; 3], u: &[DVec3; 3], eps: f64) -> bool {
    let n = (u[1] - u[0]).cross(u[2] - u[0]);
    let len = n.length();
    if len <= 1e-300 {
        return false;
    }
    let n = n / len;
    let d: [f64; 3] = std::array::from_fn(|k| n.dot(t[k] - u[0]));
    d.iter().all(|&x| x > eps) || d.iter().all(|&x| x < -eps)
}

/// Whether any triangle of `a` (in B-local space through `rel`) comes within
/// `eps` of a triangle of `b`: crossing, touching, coplanar or coincident
/// faces all count. Candidate pairs come from the BVH of `b` with each
/// triangle's box padded by `eps`; only those pairs get an exact
/// triangle-triangle distance, so apart parts cost one cheap box query per
/// triangle. Stops at the first pair.
fn triangles_within(a: &PreparedMesh, b: &PreparedMesh, rel: &Pose, eps: f64) -> bool {
    if !boxes_meet(&moved_box(a, rel), &b.aabb, eps) {
        return false;
    }
    let pad = DVec3::splat(eps);
    for ia in 0..a.tri.num_triangles() {
        let c = a.corners_in(ia, rel);
        let bounds = Aabb::new(
            c[0].min(c[1]).min(c[2]) - pad,
            c[0].max(c[1]).max(c[2]) + pad,
        );
        if !boxes_meet(&bounds, &b.aabb, 0.0) {
            continue;
        }
        let mut mine = None;
        for ib in b.tri.bvh().intersect_aabb(&bounds) {
            let theirs = b.tri.triangle(ib);
            // Cheap exact rejection: all corners of one triangle more than
            // `eps` on one side of the other's plane means it is farther
            // than `eps` from the whole triangle.
            let other = [theirs.a, theirs.b, theirs.c];
            if clear_of_plane(&c, &other, eps) || clear_of_plane(&other, &c, eps) {
                continue;
            }
            let mine = mine.get_or_insert_with(|| Triangle::new(c[0], c[1], c[2]));
            if let Ok(d) =
                query::distance(&ParryPose::IDENTITY, mine, &ParryPose::IDENTITY, &theirs)
                && d.distance <= eps
            {
                return true;
            }
        }
    }
    false
}

/// Deepest overlap (mm) of two posed closed meshes, 0 when they do not
/// overlap: the same answer as [`overlap`] (`depth` when `overlaps()`, else
/// 0), found cheaply for the common case of parts that do not meet.
///
/// If no triangle of one mesh is within the tolerance of a triangle of the
/// other, the surfaces neither cross, touch nor coincide, so [`overlap`]
/// can only find nesting, one closed surface wholly inside the other. Then
/// every vertex of the inner one is inside the outer one, and since the
/// surfaces never meet a connected component does not switch sides, so one
/// vertex per component of each mesh decides it. The full [`overlap`] (which
/// probes every vertex and every triangle centroid, and is what costs) runs
/// only when the surfaces meet or nesting holds. Meant for sweeps with many
/// positions, almost all of them apart.
pub fn overlap_depth(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
) -> Result<f64, MeasureError> {
    a.require_closed("a")?;
    b.require_closed("b")?;
    let eps = tolerance(a, b);
    let rel_ab = relative(pose_a, pose_b);
    if !triangles_within(a, b, &rel_ab, eps) {
        let inside = |from: &PreparedMesh, into: &PreparedMesh, rel: &Pose| {
            from.seeds.iter().any(|&i| {
                let p = rel.apply(from.tri.vertices()[i as usize]);
                point_in_box(&into.aabb, p, 0.0) && probe(into, p, eps).0 > 0.0
            })
        };
        if !inside(a, b, &rel_ab) && !inside(b, a, &relative(pose_b, pose_a)) {
            return Ok(0.0);
        }
    }
    let o = overlap_unchecked(a, pose_a, b, pose_b);
    Ok(if o.overlaps() { o.depth } else { 0.0 })
}

/// Local faces and component seeds inspected per mesh when a full overlap
/// probe would walk millions of triangles.
const OVERLAP_SAMPLE_BUDGET: usize = 4_096;

/// Combined face count above which placement overlap checks use bounded
/// spatial sampling instead of allocating and walking an exact tracker.
pub(crate) const HEAVY_MESH_TRIANGLES: usize = 80_000;

/// A lower bound on [`overlap_depth`] from a bounded set of faces local to
/// the posed intersection region. A result above `limit` was actually
/// measured. At or below `limit`, an unvisited face can be deeper.
/// `INFINITY` means `cancelled` fired; the caller drops it.
///
/// Placement search and dense overlap sweeps use this to avoid allocating
/// an [`OverlapTracker`] over large meshes.
pub(crate) fn budgeted_overlap_depth(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    limit: f64,
    cancelled: &dyn Fn() -> bool,
) -> f64 {
    if !a.closed || !b.closed {
        return f64::INFINITY;
    }
    if cancelled() {
        return f64::INFINITY;
    }
    let eps = tolerance(a, b);
    let rel_ab = relative(pose_a, pose_b);
    if !boxes_meet(&moved_box(a, &rel_ab), &b.aabb, eps) {
        return 0.0;
    }
    let faces_a = local_sample_faces(a, b, &rel_ab, eps);
    let mut depth = sampled_inside(a, b, &rel_ab, eps, limit, cancelled, &faces_a, true);
    if depth > limit {
        return depth;
    }
    let rel_ba = relative(pose_b, pose_a);
    let faces_b = local_sample_faces(b, a, &rel_ba, eps);
    depth = depth.max(sampled_inside(
        b, a, &rel_ba, eps, limit, cancelled, &faces_b, true,
    ));

    // A crossing can identify relevant faces beyond the sampling cap. Use
    // those faces for extra inside probes, rather than treating the crossing
    // planes' depth estimate as a lower bound.
    for (from, into, rel, inverse, source, target) in [
        (a, b, &rel_ab, &rel_ba, &faces_a, &faces_b),
        (b, a, &rel_ba, &rel_ab, &faces_b, &faces_a),
    ] {
        if depth > limit {
            break;
        }
        if target.len() < OVERLAP_SAMPLE_BUDGET {
            continue;
        }
        let Some(extra) = sampled_crossing_faces(from, into, rel, eps, source, target, cancelled)
        else {
            return f64::INFINITY;
        };
        depth = depth.max(sampled_inside(
            into, from, inverse, eps, limit, cancelled, &extra, false,
        ));
    }
    depth
}

fn local_sample_faces(a: &PreparedMesh, b: &PreparedMesh, rel: &Pose, eps: f64) -> Vec<u32> {
    let local_box = local_overlap_box(a, b, rel, eps);
    a.tri
        .bvh()
        .intersect_aabb(&local_box)
        .take(OVERLAP_SAMPLE_BUDGET)
        .collect()
}

/// Unvisited target faces selected by a bounded local triangle crossing check.
fn sampled_crossing_faces(
    a: &PreparedMesh,
    b: &PreparedMesh,
    rel: &Pose,
    eps: f64,
    source: &[u32],
    target: &[u32],
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u32>> {
    let pad = DVec3::splat(eps);
    let mut seen: HashSet<u32> = target.iter().copied().collect();
    let mut faces = Vec::new();
    for (sample, &ia) in source.iter().enumerate() {
        if sample % 64 == 0 && cancelled() {
            return None;
        }
        let t = a.corners_in(ia as usize, rel);
        let bounds = Aabb::new(
            t[0].min(t[1]).min(t[2]) - pad,
            t[0].max(t[1]).max(t[2]) + pad,
        );
        // Bound pair checks even if many triangles share a bounding box.
        for ib in b.tri.bvh().intersect_aabb(&bounds).take(64) {
            if seen.contains(&ib) {
                continue;
            }
            let u = b.tri.triangle(ib);
            if crossing(&t, &[u.a, u.b, u.c], eps).is_some() {
                seen.insert(ib);
                faces.push(ib);
                if faces.len() == OVERLAP_SAMPLE_BUDGET {
                    return Some(faces);
                }
            }
        }
    }
    Some(faces)
}

/// Deepest of the selected vertices, centroids and optional component seeds.
#[allow(clippy::too_many_arguments)]
fn sampled_inside(
    a: &PreparedMesh,
    b: &PreparedMesh,
    rel: &Pose,
    eps: f64,
    stop_above: f64,
    cancelled: &dyn Fn() -> bool,
    faces: &[u32],
    include_seeds: bool,
) -> f64 {
    let mut deepest = 0.0f64;
    if include_seeds {
        for (i, &v) in a.seeds.iter().take(OVERLAP_SAMPLE_BUDGET).enumerate() {
            if i % 64 == 0 && cancelled() {
                return f64::INFINITY;
            }
            deepest = deepest.max(probe(b, rel.apply(a.tri.vertices()[v as usize]), eps).0);
            if deepest > stop_above {
                return deepest;
            }
        }
    }
    for (i, &ia) in faces.iter().enumerate() {
        if i % 64 == 0 && cancelled() {
            return f64::INFINITY;
        }
        let c = a.corners_in(ia as usize, rel);
        for &v in &c {
            deepest = deepest.max(probe(b, v, eps).0);
            if deepest > stop_above {
                return deepest;
            }
        }
        deepest = deepest.max(centroid_inside(b, &c, eps));
        if deepest > stop_above {
            return deepest;
        }
    }
    deepest
}

fn overlap_unchecked(a: &PreparedMesh, pose_a: &Pose, b: &PreparedMesh, pose_b: &Pose) -> Overlap {
    overlap_interruptible(a, pose_a, b, pose_b, &|| false, f64::INFINITY)
}

fn overlap_interruptible(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    cancelled: &dyn Fn() -> bool,
    stop_above: f64,
) -> Overlap {
    let eps = tolerance(a, b);
    let rel_ab = relative(pose_a, pose_b);
    if !boxes_meet(&moved_box(a, &rel_ab), &b.aabb, eps) {
        return Overlap {
            surfaces_cross: false,
            contained: false,
            depth: 0.0,
            volume: None,
        };
    }
    let rel_ba = relative(pose_b, pose_a);
    // When the caller only needs to reject poses above a limit, one deep
    // sample suffices. Inspect crossings only if the sampled depth cannot
    // reject the pose. Crossings can supply a fallback depth at zero.
    let mut sample_depth = deepest_inside(a, b, &rel_ab, eps, cancelled, stop_above);
    if sample_depth <= stop_above {
        sample_depth = sample_depth.max(deepest_inside(b, a, &rel_ba, eps, cancelled, stop_above));
    }
    if sample_depth > stop_above || cancelled() {
        return Overlap {
            surfaces_cross: false,
            contained: false,
            depth: sample_depth,
            volume: None,
        };
    }
    let mut surfaces_cross = false;
    let mut local_depth = 0.0f64;
    each_crossing(
        a,
        b,
        &rel_ab,
        eps,
        |found| {
            surfaces_cross = true;
            local_depth = local_depth.max(found.depth);
            true
        },
        cancelled,
    );
    let contained = !surfaces_cross && sample_depth > 0.0;
    let depth = if sample_depth > 0.0 {
        sample_depth
    } else if surfaces_cross {
        local_depth
    } else {
        0.0
    };
    Overlap {
        surfaces_cross,
        contained,
        depth,
        volume: None,
    }
}

/// How far two posed meshes are from being the same surface: the largest
/// distance from any vertex of either mesh to the surface of the other
/// (0 for identical shells, whatever their triangulation or vertex order).
/// Exact up to the BVH queries; vertices only, so two shells that differ
/// only between their vertices read as equal.
pub fn surface_deviation(a: &PreparedMesh, pose_a: &Pose, b: &PreparedMesh, pose_b: &Pose) -> f64 {
    let one_way = |a: &PreparedMesh, b: &PreparedMesh, rel: &Pose| {
        a.tri
            .vertices()
            .iter()
            .map(|v| {
                let p = rel.apply(*v);
                (p - b.tri.project_local_point(p, false).point).length()
            })
            .fold(0.0_f64, f64::max)
    };
    one_way(a, b, &relative(pose_a, pose_b)).max(one_way(b, a, &relative(pose_b, pose_a)))
}

/// Repeated [`overlap_depth`] of the same two closed meshes at a sequence of
/// poses (a sweep, a walk along a freedom), each answer exactly
/// `overlap_depth` at that pose, for much less work.
///
/// The answer depends only on where the samples (vertices and triangle
/// centroids, see `deepest_inside`) lie against the other mesh. A sample
/// farther than `eps` outside the other mesh probes 0, and keeps probing 0
/// until it has moved that far; a triangle whose centroid is farther from
/// the other mesh than the triangle's own size cannot cross it until it has
/// moved the difference. Between two poses every point moves at most
/// `|D(o) - o| + 2 sin(θ/2) |y - o|` (`D` the relative motion, `θ` its
/// angle, `o` a fixed point), so the tracker sums those bounds and probes a
/// sample again only once its sum could reach the distance it had. Samples
/// in contact or inside are probed at every pose, as before; skipped ones
/// contribute exactly the 0 they would have, so the depth is the same.
pub struct OverlapTracker<'m> {
    a: &'m PreparedMesh,
    b: &'m PreparedMesh,
    eps: f64,
    /// Reference points: where `a`'s box centre was at the first pose (for
    /// `a`'s samples, in `b`'s frame) and `a`'s box centre (for `b`'s
    /// samples, in `a`'s frame).
    origin_b: DVec3,
    origin_a: DVec3,
    /// The previous relative pose, and the running sums of the motion
    /// bounds since the first pose: translations of each origin, and chord
    /// factors.
    last: Option<Pose>,
    moved_b: f64,
    moved_a: f64,
    turned: f64,
    a_vertices: Vec<Skip>,
    a_centroids: Vec<Skip>,
    b_vertices: Vec<Skip>,
    b_centroids: Vec<Skip>,
    /// Per triangle of `a`: when it may cross `b` again.
    a_crossings: Vec<Skip>,
    /// Per triangle of `a`, the farthest of its corners from its centroid.
    a_reach: Vec<f64>,
    /// Which of `b`'s vertices this pose has visited (`== stamp`).
    b_seen: Vec<u64>,
    stamp: u64,
}

/// A sample known not to change while the motion since `moved`/`turned`
/// (the sums when it was probed) stays below `safe`, for points within
/// `radius` of the origin.
#[derive(Clone, Copy)]
struct Skip {
    moved: f64,
    turned: f64,
    radius: f64,
    safe: f64,
}

impl Skip {
    const NONE: Skip = Skip {
        moved: 0.0,
        turned: 0.0,
        radius: 0.0,
        safe: 0.0,
    };

    fn holds(&self, moved: f64, turned: f64) -> bool {
        self.safe > 0.0 && (moved - self.moved) + (turned - self.turned) * self.radius < self.safe
    }

    /// Unchanged while it moves less than `safe` (a point now `radius`
    /// from the origin stays within `radius + safe` of it meanwhile).
    fn new(moved: f64, turned: f64, radius: f64, safe: f64) -> Skip {
        if safe <= 0.0 {
            return Skip::NONE;
        }
        let safe = safe * (1.0 - 1e-9) - 1e-12;
        Skip {
            moved,
            turned,
            radius: radius + safe,
            safe,
        }
    }
}

impl<'m> OverlapTracker<'m> {
    /// `None` unless both meshes are closed (when [`overlap_depth`] errs).
    pub fn new(a: &'m PreparedMesh, b: &'m PreparedMesh) -> Option<Self> {
        if !a.closed || !b.closed {
            return None;
        }
        let a_reach = (0..a.tri.num_triangles())
            .map(|i| {
                let c = a.corners_in(i, &Pose::IDENTITY);
                let centroid = (c[0] + c[1] + c[2]) / 3.0;
                c.iter()
                    .map(|p| (*p - centroid).length())
                    .fold(0.0, f64::max)
            })
            .collect();
        Some(Self {
            a,
            b,
            eps: tolerance(a, b),
            origin_b: (b.aabb.mins + b.aabb.maxs) / 2.0,
            origin_a: (a.aabb.mins + a.aabb.maxs) / 2.0,
            last: None,
            moved_b: 0.0,
            moved_a: 0.0,
            turned: 0.0,
            a_vertices: vec![Skip::NONE; a.tri.vertices().len()],
            a_centroids: vec![Skip::NONE; a.tri.num_triangles()],
            b_vertices: vec![Skip::NONE; b.tri.vertices().len()],
            b_centroids: vec![Skip::NONE; b.tri.num_triangles()],
            a_crossings: vec![Skip::NONE; a.tri.num_triangles()],
            a_reach,
            b_seen: vec![0; b.tri.vertices().len()],
            stamp: 0,
        })
    }

    /// Exactly `overlap_depth(a, pose_a, b, pose_b)`.
    pub fn depth(&mut self, pose_a: &Pose, pose_b: &Pose) -> f64 {
        self.depth_up_to(pose_a, pose_b, f64::INFINITY, &|| false)
    }

    /// Exact at or below `limit`, with early rejection above it.
    /// `cancelled` aborts with `INFINITY`; the caller discards that answer.
    pub(crate) fn depth_up_to(
        &mut self,
        pose_a: &Pose,
        pose_b: &Pose,
        limit: f64,
        cancelled: &dyn Fn() -> bool,
    ) -> f64 {
        let rel_ab = relative(pose_a, pose_b);
        let rel_ba = relative(pose_b, pose_a);
        if let Some(last) = self.last {
            // Motion of `a`'s points in `b`'s frame, and of `b`'s in `a`'s.
            let d_ab = rel_ab.then_after(&last.inverse());
            let d_ba = rel_ba.then_after(&last);
            self.moved_b += (d_ab.apply(self.origin_b) - self.origin_b).length();
            self.moved_a += (d_ba.apply(self.origin_a) - self.origin_a).length();
            // 2 sin(θ/2): the chord a unit radius sweeps (same angle both ways).
            self.turned += 2.0 * d_ab.quat().normalize().xyz().length().min(1.0);
        }
        if self.last.is_none() {
            // Measure `a`'s samples from where `a` starts (any fixed point
            // will do; a near one keeps the rotation term small).
            self.origin_b = rel_ab.apply((self.a.aabb.mins + self.a.aabb.maxs) / 2.0);
        }
        self.last = Some(rel_ab);
        let (a, b, eps) = (self.a, self.b, self.eps);
        let (moved_b, moved_a, turned) = (self.moved_b, self.moved_a, self.turned);
        let (origin_a, origin_b) = (self.origin_a, self.origin_b);
        // Probe a sample and record how long it cannot change.
        let check = |into: &PreparedMesh, p: DVec3, origin: DVec3, moved: f64, skip: &mut Skip| {
            let (depth, on_surface, clear) = probe_clear(into, p, eps);
            *skip = if depth == 0.0 && !on_surface {
                Skip::new(moved, turned, (p - origin).length(), clear - eps)
            } else {
                Skip::NONE
            };
            (depth, on_surface, clear)
        };
        let mut sample_depth = 0.0f64;
        for (i, v) in a.tri.vertices().iter().enumerate() {
            if i % 256 == 0 && cancelled() {
                return f64::INFINITY;
            }
            if self.a_vertices[i].holds(moved_b, turned) {
                continue;
            }
            let p = rel_ab.apply(*v);
            sample_depth =
                sample_depth.max(check(b, p, origin_b, moved_b, &mut self.a_vertices[i]).0);
            if sample_depth > limit {
                return sample_depth;
            }
        }
        for ia in 0..a.tri.num_triangles() {
            if ia % 256 == 0 && cancelled() {
                return f64::INFINITY;
            }
            if self.a_centroids[ia].holds(moved_b, turned) {
                continue;
            }
            let c = a.corners_in(ia, &rel_ab);
            let centroid = (c[0] + c[1] + c[2]) / 3.0;
            let (depth, on_surface, clear) =
                check(b, centroid, origin_b, moved_b, &mut self.a_centroids[ia]);
            // Every point of the triangle is within its reach of the
            // centroid, so the triangle cannot meet `b` before moving
            // `clear - reach`.
            let reach = self.a_reach[ia];
            self.a_crossings[ia] = if depth == 0.0 {
                Skip::new(
                    moved_b,
                    turned,
                    (centroid - origin_b).length() + reach,
                    clear - reach,
                )
            } else {
                Skip::NONE
            };
            sample_depth = sample_depth.max(depth);
            if on_surface {
                let normal = (c[1] - c[0]).cross(c[2] - c[0]);
                if let Some(unit) = normal.try_normalize() {
                    sample_depth =
                        sample_depth.max(probe(b, centroid - unit * (10.0 * eps), eps).0);
                }
            }
            if sample_depth > limit {
                return sample_depth;
            }
        }
        // `b`'s samples only matter inside `a`'s box: a point outside it
        // probes 0 (see `probe`). So visit only `b`'s triangles that meet
        // that box (in `b`'s frame, padded for the rotated `eps` margin),
        // their corners once each: a large fixed part costs what lies near
        // the moving one, not its whole size.
        let region = moved_box(a, &rel_ab);
        let pad = DVec3::splat(2.0 * eps);
        let region = Aabb::new(region.mins - pad, region.maxs + pad);
        if boxes_meet(&region, &b.aabb, 0.0) {
            self.stamp += 1;
            let stamp = self.stamp;
            let indices = b.tri.indices();
            for (n, ib) in b.tri.bvh().intersect_aabb(&region).enumerate() {
                if n % 256 == 0 && cancelled() {
                    return f64::INFINITY;
                }
                let ib = ib as usize;
                for &vi in &indices[ib] {
                    let vi = vi as usize;
                    if self.b_seen[vi] == stamp {
                        continue;
                    }
                    self.b_seen[vi] = stamp;
                    if self.b_vertices[vi].holds(moved_a, turned) {
                        continue;
                    }
                    let v = b.tri.vertices()[vi];
                    let p = rel_ba.apply(v);
                    sample_depth = sample_depth
                        .max(check(a, p, origin_a, moved_a, &mut self.b_vertices[vi]).0);
                    if sample_depth > limit {
                        return sample_depth;
                    }
                }
                if self.b_centroids[ib].holds(moved_a, turned) {
                    continue;
                }
                let c = b.corners_in(ib, &rel_ba);
                let centroid = (c[0] + c[1] + c[2]) / 3.0;
                let (depth, on_surface, _) =
                    check(a, centroid, origin_a, moved_a, &mut self.b_centroids[ib]);
                sample_depth = sample_depth.max(depth);
                if on_surface {
                    let normal = (c[1] - c[0]).cross(c[2] - c[0]);
                    if let Some(unit) = normal.try_normalize() {
                        sample_depth =
                            sample_depth.max(probe(a, centroid - unit * (10.0 * eps), eps).0);
                    }
                }
                if sample_depth > limit {
                    return sample_depth;
                }
            }
        }
        // Crossing depths only contribute when there is no interior sample.
        if sample_depth > 0.0 {
            return sample_depth;
        }
        let mut local_depth = 0.0f64;
        if boxes_meet(&moved_box(a, &rel_ab), &b.aabb, eps) {
            let pad = DVec3::splat(eps);
            for ia in 0..a.tri.num_triangles() {
                if self.a_crossings[ia].holds(moved_b, turned) {
                    continue;
                }
                let corners = a.corners_in(ia, &rel_ab);
                let bounds = Aabb::new(
                    corners[0].min(corners[1]).min(corners[2]) - pad,
                    corners[0].max(corners[1]).max(corners[2]) + pad,
                );
                if !boxes_meet(&bounds, &b.aabb, 0.0) {
                    continue;
                }
                for ib in b.tri.bvh().intersect_aabb(&bounds) {
                    let u = b.tri.triangle(ib);
                    if let Some(found) = crossing(&corners, &[u.a, u.b, u.c], eps) {
                        local_depth = local_depth.max(found.depth);
                    }
                }
            }
        }
        local_depth
    }

    /// How far (mm of point motion) the samples of the last completed probe
    /// can still travel without meeting the other mesh. `0` when any moving
    /// sample is already in contact or inside, or before the first probe.
    /// A caller that steps by less than this gets the same overlap depths as
    /// probing every step: the skipped poses are still clear.
    pub(crate) fn slide_room(&self) -> f64 {
        let room = |moved: f64, turned: f64, skip: &Skip| -> Option<f64> {
            if skip.safe <= 0.0 {
                return None;
            }
            let used = (moved - skip.moved) + (turned - skip.turned) * skip.radius;
            Some((skip.safe - used).max(0.0))
        };
        let mut best = f64::INFINITY;
        for skip in self
            .a_vertices
            .iter()
            .chain(&self.a_centroids)
            .chain(&self.a_crossings)
        {
            match room(self.moved_b, self.turned, skip) {
                Some(left) => best = best.min(left),
                None => return 0.0,
            }
        }
        if best.is_finite() { best } else { 0.0 }
    }
}

/// [`probe`], plus a lower bound on the distance from `p` to `b`'s surface
/// (its distance to `b`'s box when outside it).
fn probe_clear(b: &PreparedMesh, p: DVec3, eps: f64) -> (f64, bool, f64) {
    if !point_in_box(&b.aabb, p, eps) {
        let outside = (b.aabb.mins - p).max(p - b.aabb.maxs).max(DVec3::ZERO);
        return (0.0, false, outside.length());
    }
    let projection = b.tri.project_local_point(p, false);
    let distance = (p - projection.point).length();
    let depth = if distance > eps && b.holds(p, &projection) {
        distance
    } else {
        0.0
    };
    (depth, distance <= eps, distance)
}

/// [`surface_deviation`] when it is at most `cap`; otherwise some value
/// above `cap`, found without measuring the rest. Stops at the first vertex
/// farther than `cap` from the other surface, so a comparison against a
/// threshold (or the best so far) costs a few projections for poses that
/// are clearly apart.
pub fn surface_deviation_capped(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    cap: f64,
) -> f64 {
    surface_deviation_interruptible(a, pose_a, b, pose_b, cap, &|| false)
}

pub(crate) fn surface_deviation_interruptible(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    cap: f64,
    cancelled: &dyn Fn() -> bool,
) -> f64 {
    let one_way = |a: &PreparedMesh, b: &PreparedMesh, rel: &Pose| {
        let mut worst = 0.0_f64;
        let rotation = rel.quat();
        let offset = rel.offset();
        let radius = cap.next_up();
        for (i, v) in a.tri.vertices().iter().enumerate() {
            if i % 256 == 0 && cancelled() {
                return f64::INFINITY;
            }
            let p = rotation * *v + offset;
            let Some(projection) = b.tri.project_local_point_with_max_dist(p, false, radius) else {
                return f64::INFINITY;
            };
            worst = worst.max((p - projection.point).length());
            if worst > cap {
                break;
            }
        }
        worst
    };
    let there = one_way(a, b, &relative(pose_a, pose_b));
    if there > cap {
        return there;
    }
    there.max(one_way(b, a, &relative(pose_b, pose_a)))
}

/// The largest distance from any of `points` (in the common frame) to the
/// surface of `mesh` posed at `pose`; 0 for no points.
pub fn max_distance_to_surface(mesh: &PreparedMesh, pose: &Pose, points: &[DVec3]) -> f64 {
    let back = pose.inverse();
    points
        .iter()
        .map(|p| {
            let local = back.apply(*p);
            (local - mesh.tri.project_local_point(local, false).point).length()
        })
        .fold(0.0_f64, f64::max)
}

/// Approximate area in contact. Each side's triangles are tested against the
/// other mesh: a triangle whose centroid and corners all lie within
/// `tolerance` counts in full; one that only partly touches is split into
/// sub-triangles and each piece whose centroid is near counts. Both
/// directions are measured and the one sampled more finely where it was split
/// wins (exact beats sampled; ties take the larger), so a small part on a big
/// coarse plate reports the part's footprint, and a washer overhanging a hex
/// head reports the part that touches. Deterministic.
pub fn contact_area(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    tolerance: f64,
) -> f64 {
    contact_interruptible(a, pose_a, b, pose_b, tolerance, &|| false)
}

fn contact_interruptible(
    a: &PreparedMesh,
    pose_a: &Pose,
    b: &PreparedMesh,
    pose_b: &Pose,
    tolerance: f64,
    cancelled: &dyn Fn() -> bool,
) -> f64 {
    let (ab, res_ab) = one_sided_contact(a, b, &relative(pose_a, pose_b), tolerance, cancelled);
    let (ba, res_ba) = one_sided_contact(b, a, &relative(pose_b, pose_a), tolerance, cancelled);
    match res_ab.total_cmp(&res_ba) {
        std::cmp::Ordering::Less => ab,
        std::cmp::Ordering::Greater => ba,
        std::cmp::Ordering::Equal => ab.max(ba),
    }
}

/// `(area, resolution)`: the contact area of `a`'s triangles against `b`, and
/// the longest edge of a sampled piece that was counted (0 when every counted
/// triangle touched in full, so the area is exact up to `tolerance`).
fn one_sided_contact(
    a: &PreparedMesh,
    b: &PreparedMesh,
    rel: &Pose,
    tolerance: f64,
    cancelled: &dyn Fn() -> bool,
) -> (f64, f64) {
    if !boxes_meet(&moved_box(a, rel), &b.aabb, tolerance) {
        return (0.0, 0.0);
    }
    let near = |p: DVec3| {
        point_in_box(&b.aabb, p, tolerance)
            && b.tri
                .project_local_point_with_max_dist(p, false, tolerance)
                .is_some()
    };
    // Large triangles are split into an n×n grid of sub-triangles so a face
    // that only partly touches (a washer overhanging a hex head) still counts
    // the part that does. Sample spacing is 1/50 of the larger diagonal.
    let spacing = (a.diagonal.max(b.diagonal) / 50.0).max(1e-9);
    let mut area = 0.0;
    let mut resolution = 0.0f64;
    for ia in 0..a.tri.num_triangles() {
        if ia % 256 == 0 && cancelled() {
            break;
        }
        let c = a.corners_in(ia, rel);
        let total = (c[1] - c[0]).cross(c[2] - c[0]).length() / 2.0;
        let centroid = (c[0] + c[1] + c[2]) / 3.0;
        let corners_near = c.iter().filter(|p| near(**p)).count();
        if corners_near == 3 && near(centroid) {
            area += total;
            continue;
        }
        let longest = (c[1] - c[0])
            .length()
            .max((c[2] - c[1]).length())
            .max((c[0] - c[2]).length());
        let n = ((longest / spacing).ceil() as usize).clamp(1, MAX_CONTACT_SPLIT);
        if n == 1 && corners_near == 0 && !near(centroid) {
            continue;
        }
        let edge = longest / n as f64;
        let before = area;
        let piece = total / (n * n) as f64;
        let at =
            |i: f64, j: f64| c[0] + (c[1] - c[0]) * (i / n as f64) + (c[2] - c[0]) * (j / n as f64);
        for i in 0..n {
            for j in 0..n - i {
                let (fi, fj) = (i as f64, j as f64);
                // Upright sub-triangle, then the inverted one beside it.
                let up = (at(fi, fj) + at(fi + 1.0, fj) + at(fi, fj + 1.0)) / 3.0;
                if near(up) {
                    area += piece;
                }
                if j + 1 < n - i {
                    let down = (at(fi + 1.0, fj) + at(fi + 1.0, fj + 1.0) + at(fi, fj + 1.0)) / 3.0;
                    if near(down) {
                        area += piece;
                    }
                }
            }
        }
        if area > before {
            resolution = resolution.max(edge);
        }
    }
    (area, resolution)
}

/// Most sub-triangles per edge when sampling contact (`n²` per triangle).
const MAX_CONTACT_SPLIT: usize = 8;

/// [`PoseScorer`] backed by this module, caching [`PreparedMesh`] per input
/// mesh so a solver can call it thousands of times.
///
/// `score` returns `(penetration depth, contact area)` with the moving mesh
/// at `pose` and the fixed mesh at the identity. Penetration is the depth from
/// [`overlap`], computed even for open meshes: there the inside test uses the
/// pseudo-normal of the nearest surface point, which is right for a nearly
/// closed shell and may miss or invent penetration right at a hole, so treat
/// it as an estimate. Contact area is [`contact_area`] with
/// `contact_tolerance`. A mesh that cannot be prepared (empty or invalid)
/// scores `(0.0, 0.0)`.
///
/// The cache key is the buffer address, the lengths and a hash of a sample of
/// vertices and triangles; mutate a mesh in place without changing those and
/// you may get a stale entry. Create a new scorer per solve.
type CacheKey = (usize, usize, usize, u64);

pub struct MeshScorer<'a> {
    cancelled: &'a (dyn Fn() -> bool + Sync),
    pub contact_tolerance: f64,
    cache: Mutex<HashMap<CacheKey, Option<Arc<PreparedMesh>>>>,
}

impl<'a> MeshScorer<'a> {
    pub fn new(contact_tolerance: f64) -> Self {
        Self {
            contact_tolerance,
            cancelled: &|| false,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn cancellable(cancelled: &'a (dyn Fn() -> bool + Sync)) -> Self {
        Self {
            cancelled,
            ..Self::new(0.05)
        }
    }

    pub(crate) fn prepared(&self, mesh: &Mesh) -> Option<Arc<PreparedMesh>> {
        let key = (
            mesh.vertices.as_ptr() as usize,
            mesh.vertices.len(),
            mesh.triangles.len(),
            sample_hash(mesh),
        );
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() > 16 && !cache.contains_key(&key) {
            cache.clear();
        }
        cache
            .entry(key)
            .or_insert_with(|| PreparedMesh::new(mesh).ok().map(Arc::new))
            .clone()
    }
}

impl Default for MeshScorer<'_> {
    fn default() -> Self {
        Self::new(0.05)
    }
}

fn sample_hash(mesh: &Mesh) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |x: u64| {
        h ^= x;
        h = h.wrapping_mul(0x100000001b3);
    };
    let step = (mesh.vertices.len() / 64).max(1);
    for v in mesh.vertices.iter().step_by(step) {
        v.to_array().iter().for_each(|c| mix(c.to_bits()));
    }
    let step = (mesh.triangles.len() / 64).max(1);
    for t in mesh.triangles.iter().step_by(step) {
        t.iter().for_each(|i| mix(u64::from(*i)));
    }
    h
}

impl PoseScorer for MeshScorer<'_> {
    fn cancelled(&self) -> bool {
        (self.cancelled)()
    }

    fn score(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> (f64, f64) {
        (
            self.penetration(moving, pose, fixed),
            self.contact(moving, pose, fixed),
        )
    }

    fn penetration(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> f64 {
        self.penetration_up_to(moving, pose, fixed, f64::INFINITY)
    }

    fn penetration_up_to(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh, limit: f64) -> f64 {
        if self.cancelled() {
            return f64::INFINITY;
        }
        let (Some(a), Some(b)) = (self.prepared(moving), self.prepared(fixed)) else {
            return 0.0;
        };
        overlap_interruptible(&a, pose, &b, &Pose::IDENTITY, self.cancelled, limit).depth
    }

    fn contact(&self, moving: &Mesh, pose: &Pose, fixed: &Mesh) -> f64 {
        if self.cancelled() {
            return 0.0;
        }
        let (Some(a), Some(b)) = (self.prepared(moving), self.prepared(fixed)) else {
            return 0.0;
        };
        contact_interruptible(
            &a,
            pose,
            &b,
            &Pose::IDENTITY,
            self.contact_tolerance,
            self.cancelled,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DQuat;

    /// Tessellated axis-aligned box, 12 triangles, outward winding.
    fn cuboid(min: DVec3, max: DVec3) -> Mesh {
        let v = |x: usize, y: usize, z: usize| {
            DVec3::new(
                if x == 0 { min.x } else { max.x },
                if y == 0 { min.y } else { max.y },
                if z == 0 { min.z } else { max.z },
            )
        };
        let vertices = vec![
            v(0, 0, 0),
            v(1, 0, 0),
            v(1, 1, 0),
            v(0, 1, 0),
            v(0, 0, 1),
            v(1, 0, 1),
            v(1, 1, 1),
            v(0, 1, 1),
        ];
        let triangles = vec![
            [0, 2, 1],
            [0, 3, 2], // bottom (-z)
            [4, 5, 6],
            [4, 6, 7], // top
            [0, 1, 5],
            [0, 5, 4], // -y
            [2, 3, 7],
            [2, 7, 6], // +y
            [1, 2, 6],
            [1, 6, 5], // +x
            [3, 0, 4],
            [3, 4, 7], // -x
        ];
        Mesh {
            vertices,
            triangles,
        }
    }

    fn unit_box(x: f64, y: f64, z: f64, size: f64) -> Mesh {
        cuboid(
            DVec3::new(x, y, z),
            DVec3::new(x + size, y + size, z + size),
        )
    }

    /// UV sphere with `n` rings and `2n` segments.
    fn sphere(radius: f64, n: usize) -> Mesh {
        let mut mesh = Mesh::default();
        mesh.vertices.push(DVec3::new(0.0, 0.0, radius));
        let segments = 2 * n;
        for i in 1..n {
            let phi = std::f64::consts::PI * i as f64 / n as f64;
            for j in 0..segments {
                let theta = std::f64::consts::TAU * j as f64 / segments as f64;
                mesh.vertices.push(DVec3::new(
                    radius * phi.sin() * theta.cos(),
                    radius * phi.sin() * theta.sin(),
                    radius * phi.cos(),
                ));
            }
        }
        mesh.vertices.push(DVec3::new(0.0, 0.0, -radius));
        let ring = |i: usize, j: usize| (1 + (i - 1) * segments + j % segments) as u32;
        for j in 0..segments {
            mesh.triangles.push([0, ring(1, j), ring(1, j + 1)]);
        }
        for i in 1..n - 1 {
            for j in 0..segments {
                mesh.triangles
                    .push([ring(i, j), ring(i + 1, j), ring(i + 1, j + 1)]);
                mesh.triangles
                    .push([ring(i, j), ring(i + 1, j + 1), ring(i, j + 1)]);
            }
        }
        let last = (mesh.vertices.len() - 1) as u32;
        for j in 0..segments {
            mesh.triangles
                .push([ring(n - 1, j + 1), ring(n - 1, j), last]);
        }
        mesh
    }

    /// Tube along z from `z0` to `z1` with outer radius `outer` and bore
    /// radius `inner` (0 for a solid capped cylinder).
    fn tube(inner: f64, outer: f64, z0: f64, z1: f64, segments: usize) -> Mesh {
        let mut m = Mesh::default();
        let rings: Vec<(f64, f64)> = if inner > 0.0 {
            vec![(outer, z0), (outer, z1), (inner, z1), (inner, z0)]
        } else {
            vec![(outer, z0), (outer, z1)]
        };
        for (r, z) in &rings {
            for j in 0..segments {
                let t = std::f64::consts::TAU * j as f64 / segments as f64;
                m.vertices.push(DVec3::new(r * t.cos(), r * t.sin(), *z));
            }
        }
        let at = |ring: usize, j: usize| (ring * segments + j % segments) as u32;
        let count = rings.len();
        for ring in 0..count {
            let next = (ring + 1) % count;
            if inner == 0.0 && ring == 1 {
                continue;
            }
            for j in 0..segments {
                // Wall between consecutive rings (outer side, top annulus,
                // bore, bottom annulus), wound outward for the outer wall.
                let (a, b, c, d) = (at(ring, j), at(ring, j + 1), at(next, j + 1), at(next, j));
                m.triangles.push([a, b, c]);
                m.triangles.push([a, c, d]);
            }
        }
        if inner == 0.0 {
            // Cap centres.
            let bottom = m.vertices.len() as u32;
            m.vertices.push(DVec3::new(0.0, 0.0, z0));
            let top = bottom + 1;
            m.vertices.push(DVec3::new(0.0, 0.0, z1));
            for j in 0..segments {
                m.triangles.push([bottom, at(0, j + 1), at(0, j)]);
                m.triangles.push([top, at(1, j), at(1, j + 1)]);
            }
        }
        // Winding is fixed up by PreparedMesh::new (flood fill + volume sign),
        // but the generator's walls are consistently wound by construction.
        m
    }

    fn pose(t: [f64; 3]) -> Pose {
        Pose::new(DQuat::IDENTITY, DVec3::from_array(t))
    }

    fn prepared(mesh: &Mesh) -> PreparedMesh {
        PreparedMesh::new(mesh).unwrap()
    }

    #[test]
    fn closedness() {
        assert!(prepared(&unit_box(0.0, 0.0, 0.0, 1.0)).is_closed());
        assert!(prepared(&sphere(5.0, 12)).is_closed());
        assert!(prepared(&tube(0.0, 4.0, 0.0, 10.0, 24)).is_closed());
        assert!(prepared(&tube(3.0, 4.0, 0.0, 10.0, 24)).is_closed());
        let mut open = unit_box(0.0, 0.0, 0.0, 1.0);
        open.triangles.pop();
        assert!(!prepared(&open).is_closed());
        assert_eq!(
            PreparedMesh::new(&Mesh::default()).err(),
            Some(MeasureError::EmptyMesh)
        );
    }

    #[test]
    fn boxes_apart_exact_distance_and_witness() {
        let a = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let b = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let c = min_clearance(&a, &Pose::IDENTITY, &b, &pose([13.0, 0.0, 0.0])).unwrap();
        assert!((c.distance - 3.0).abs() < 1e-9, "{c:?}");
        assert!((c.point_a[0] - 10.0).abs() < 1e-9);
        assert!((c.point_b[0] - 13.0).abs() < 1e-9);
        // Diagonal gap: corner to corner.
        let c = min_clearance(&a, &Pose::IDENTITY, &b, &pose([13.0, 14.0, 10.0])).unwrap();
        assert!((c.distance - 5.0).abs() < 1e-9, "{c:?}");
        assert!((DVec3::from_array(c.point_a) - DVec3::new(10.0, 10.0, 10.0)).length() < 1e-9);
        assert!((DVec3::from_array(c.point_b) - DVec3::new(13.0, 14.0, 10.0)).length() < 1e-9);
        let o = overlap(&a, &Pose::IDENTITY, &b, &pose([13.0, 0.0, 0.0])).unwrap();
        assert!(!o.overlaps());
        assert_eq!(o.depth, 0.0);
    }

    #[test]
    fn touching_face_to_face_is_not_overlap() {
        let a = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let b = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        for offset in [[10.0, 0.0, 0.0], [0.0, 0.0, 10.0], [10.0, 3.0, 4.0]] {
            let o = overlap(&a, &Pose::IDENTITY, &b, &pose(offset)).unwrap();
            assert!(!o.overlaps(), "{offset:?} {o:?}");
            assert_eq!(o.depth, 0.0);
            let c = min_clearance(&a, &Pose::IDENTITY, &b, &pose(offset)).unwrap();
            assert_eq!(c.distance, 0.0, "{offset:?}");
            assert_eq!(c.point_a, c.point_b);
        }
        // Edge on edge and corner on corner.
        for offset in [[10.0, 10.0, 0.0], [10.0, 10.0, 10.0]] {
            let o = overlap(&a, &Pose::IDENTITY, &b, &pose(offset)).unwrap();
            assert!(!o.overlaps(), "{offset:?} {o:?}");
        }
        // Rest a plate on a larger plate exactly, with the fp noise of a pose.
        let plate = prepared(&cuboid(
            DVec3::new(-20.0, -20.0, 0.0),
            DVec3::new(20.0, 20.0, 2.0),
        ));
        let small = prepared(&cuboid(
            DVec3::new(-3.0, -3.0, 0.0),
            DVec3::new(3.0, 3.0, 1.0),
        ));
        let rotated = Pose::new(
            DQuat::from_rotation_z(0.7),
            DVec3::new(1.0, 2.0, 2.0 + 1e-12),
        );
        let o = overlap(&small, &rotated, &plate, &Pose::IDENTITY).unwrap();
        assert!(!o.overlaps(), "{o:?}");
        let area = contact_area(&small, &rotated, &plate, &Pose::IDENTITY, 1e-3);
        assert!((area - 36.0).abs() < 1e-6, "{area}");
    }

    #[test]
    fn interpenetrating_boxes() {
        let a = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let b = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let p = pose([9.0, 2.0, 3.0]);
        let o = overlap(&a, &Pose::IDENTITY, &b, &p).unwrap();
        assert!(o.surfaces_cross && !o.contained && o.overlaps());
        assert!((o.depth - 1.0).abs() < 1e-9, "{o:?}");
        assert!(o.volume.is_none());
        let c = min_clearance(&a, &Pose::IDENTITY, &b, &p).unwrap();
        assert_eq!(c.distance, 0.0);
        // Symmetric.
        let o2 = overlap(&b, &p, &a, &Pose::IDENTITY).unwrap();
        assert!(o2.surfaces_cross);
        assert!((o2.depth - 1.0).abs() < 1e-9);
    }

    #[test]
    fn overlap_with_coincident_surfaces_is_not_missed() {
        let a = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let b = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        // Slid halfway over: side faces coplanar, no vertex strictly inside.
        let o = overlap(&a, &Pose::IDENTITY, &b, &pose([5.0, 0.0, 0.0])).unwrap();
        assert!(o.overlaps(), "{o:?}");
        // Identical meshes in the identical pose.
        let o = overlap(&a, &Pose::IDENTITY, &b, &Pose::IDENTITY).unwrap();
        assert!(o.overlaps(), "{o:?}");
        // Small box on the floor of a big one, inside.
        let big = prepared(&unit_box(0.0, 0.0, 0.0, 100.0));
        let o = overlap(&a, &pose([20.0, 20.0, 0.0]), &big, &Pose::IDENTITY).unwrap();
        assert!(o.overlaps(), "{o:?}");
    }

    #[test]
    fn crossing_bars_have_no_vertex_inside_but_still_cross() {
        let a = prepared(&cuboid(
            DVec3::new(-10.0, -1.0, -1.0),
            DVec3::new(10.0, 1.0, 1.0),
        ));
        let b = prepared(&cuboid(
            DVec3::new(-1.0, -10.0, -1.0),
            DVec3::new(1.0, 10.0, 1.0),
        ));
        let o = overlap(&a, &Pose::IDENTITY, &b, &Pose::IDENTITY).unwrap();
        assert!(o.surfaces_cross && !o.contained);
        assert!(o.depth > 0.0);
    }

    #[test]
    fn small_box_inside_big_box_is_contained() {
        let big = prepared(&unit_box(0.0, 0.0, 0.0, 100.0));
        let small = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let p = pose([40.0, 40.0, 40.0]);
        let o = overlap(&small, &p, &big, &Pose::IDENTITY).unwrap();
        assert!(o.contained && !o.surfaces_cross && o.overlaps(), "{o:?}");
        assert!((o.depth - 50.0).abs() < 1e-9, "{o:?}");
        let c = min_clearance(&small, &p, &big, &Pose::IDENTITY).unwrap();
        assert_eq!(c.distance, 0.0);
        let c = min_clearance(&big, &Pose::IDENTITY, &small, &p).unwrap();
        assert_eq!(c.distance, 0.0);
        let o = overlap(&big, &Pose::IDENTITY, &small, &p).unwrap();
        assert!(o.contained);
    }

    #[test]
    fn shaft_in_bore_clearance_and_interference() {
        let segments = 96;
        let bore = prepared(&tube(4.0, 8.0, 0.0, 20.0, segments));
        let shaft = prepared(&tube(0.0, 3.8, 2.0, 18.0, segments));
        let c = min_clearance(&shaft, &Pose::IDENTITY, &bore, &Pose::IDENTITY).unwrap();
        // Polygons with the same vertex phase: the gap is the radial gap
        // up to chord sagitta (r (1 - cos(pi/n)) ~ 0.002).
        assert!((c.distance - 0.2).abs() < 0.01, "{c:?}");
        let o = overlap(&shaft, &Pose::IDENTITY, &bore, &Pose::IDENTITY).unwrap();
        assert!(!o.overlaps(), "{o:?}");
        // Oversized shaft: radius 4.3 vs bore 4.0.
        let big = prepared(&tube(0.0, 4.3, 2.0, 18.0, segments));
        let o = overlap(&big, &Pose::IDENTITY, &bore, &Pose::IDENTITY).unwrap();
        assert!(o.surfaces_cross, "{o:?}");
        assert!((o.depth - 0.3).abs() < 0.02, "{o:?}");
        // Exactly matching shaft touches without overlapping.
        let exact = prepared(&tube(0.0, 4.0, 2.0, 18.0, segments));
        let o = overlap(&exact, &Pose::IDENTITY, &bore, &Pose::IDENTITY).unwrap();
        assert!(!o.overlaps(), "{o:?}");
        let c = min_clearance(&exact, &Pose::IDENTITY, &bore, &Pose::IDENTITY).unwrap();
        assert_eq!(c.distance, 0.0);
        // A shaft translated sideways until it bites.
        let off = min_clearance(&shaft, &pose([0.1, 0.0, 0.0]), &bore, &Pose::IDENTITY).unwrap();
        assert!((off.distance - 0.1).abs() < 0.01, "{off:?}");
    }

    #[test]
    fn poses_are_applied() {
        let a = prepared(&cuboid(
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(10.0, 2.0, 2.0),
        ));
        let b = prepared(&unit_box(0.0, 0.0, 0.0, 2.0));
        let quarter = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2);
        // Rotate A about z: its long side now runs along +y from x = 0 to -2.
        let pa = Pose::new(quarter, DVec3::new(20.0, 0.0, 0.0));
        let c = min_clearance(&a, &pa, &b, &Pose::IDENTITY).unwrap();
        // A spans x in [18, 20]; B spans [0, 2].
        assert!((c.distance - 16.0).abs() < 1e-9, "{c:?}");
        // Same relative placement expressed by moving both.
        let shift = Pose::new(DQuat::from_rotation_x(0.4), DVec3::new(5.0, -3.0, 7.0));
        let c2 = min_clearance(
            &a,
            &shift.then_after(&pa),
            &b,
            &shift.then_after(&Pose::IDENTITY),
        )
        .unwrap();
        assert!((c2.distance - 16.0).abs() < 1e-9, "{c2:?}");
        // Witness points are in the common frame.
        assert!(
            (shift.apply(DVec3::from_array(c.point_a)) - DVec3::from_array(c2.point_a)).length()
                < 1e-9
        );
        // Overlap check agrees with an explicitly transformed mesh.
        let probe = pose([0.0, 1.0, 0.0]);
        let o1 = overlap(
            &a,
            &Pose::new(DQuat::from_rotation_z(0.3), DVec3::ZERO),
            &b,
            &probe,
        )
        .unwrap();
        let o2 = overlap(
            &prepared(
                &cuboid(DVec3::new(0.0, 0.0, 0.0), DVec3::new(10.0, 2.0, 2.0))
                    .transformed(&Pose::new(DQuat::from_rotation_z(0.3), DVec3::ZERO)),
            ),
            &Pose::IDENTITY,
            &b,
            &probe,
        )
        .unwrap();
        assert_eq!(o1.surfaces_cross, o2.surfaces_cross);
        assert!((o1.depth - o2.depth).abs() < 1e-9);
    }

    fn flipped(mesh: &Mesh, every: usize) -> Mesh {
        let mut m = mesh.clone();
        for (i, t) in m.triangles.iter_mut().enumerate() {
            if i % every == 0 {
                t.swap(1, 2);
            }
        }
        m
    }

    #[test]
    fn inconsistent_winding_gives_the_same_answers() {
        let a = unit_box(0.0, 0.0, 0.0, 10.0);
        let b = unit_box(0.0, 0.0, 0.0, 10.0);
        let p = pose([9.0, 2.0, 3.0]);
        let good = overlap(&prepared(&a), &Pose::IDENTITY, &prepared(&b), &p).unwrap();
        let mut inverted = a.clone();
        inverted.triangles.iter_mut().for_each(|t| t.swap(1, 2));
        for bad in [flipped(&a, 2), flipped(&a, 3), inverted] {
            let pb = prepared(&bad);
            assert!(pb.is_closed());
            let o = overlap(&pb, &Pose::IDENTITY, &prepared(&b), &p).unwrap();
            assert_eq!(o.surfaces_cross, good.surfaces_cross);
            assert!((o.depth - good.depth).abs() < 1e-9);
        }
        let big = prepared(&flipped(&unit_box(0.0, 0.0, 0.0, 100.0), 2));
        let o = overlap(
            &prepared(&flipped(&b, 3)),
            &pose([40.0; 3]),
            &big,
            &Pose::IDENTITY,
        )
        .unwrap();
        assert!(o.contained);
        let s = prepared(&flipped(&sphere(5.0, 10), 4));
        assert!(s.is_closed());
        let o = overlap(
            &s,
            &pose([0.0, 0.0, 9.0]),
            &prepared(&sphere(5.0, 10)),
            &Pose::IDENTITY,
        )
        .unwrap();
        assert!(o.surfaces_cross && o.depth > 0.5);
    }

    /// Two boxes that meet along one edge or a whole wall, welded together.
    fn joined(a: Mesh, b: Mesh) -> Mesh {
        let soup: Vec<_> = [&a, &b]
            .into_iter()
            .flat_map(|m| (0..m.triangles.len()).map(|t| m.corners(t)))
            .map(|c| c.map(|p| p.to_array().map(|x| x as f32)))
            .collect();
        Mesh::from_soup(&soup)
    }

    #[test]
    fn touching_bodies_are_closed_and_measured_one_by_one() {
        let probe = prepared(&unit_box(0.0, 0.0, 0.0, 1.0));
        let depth = |mesh: &PreparedMesh, at: [f64; 3]| {
            overlap_depth(mesh, &Pose::IDENTITY, &probe, &pose(at)).unwrap()
        };
        // Sharing an edge only: the quadrants without a box are outside.
        let edge = prepared(&joined(
            unit_box(0.0, 0.0, 0.0, 10.0),
            unit_box(10.0, 10.0, 0.0, 10.0),
        ));
        assert!(edge.is_closed());
        assert_eq!(edge.bodies.len(), 2);
        for inside in [[8.5, 8.5, 4.5], [10.5, 10.5, 4.5]] {
            assert!(depth(&edge, inside) > 0.4, "{inside:?}");
        }
        for outside in [[8.5, 10.5, 4.5], [10.5, 8.5, 4.5]] {
            assert_eq!(depth(&edge, outside), 0.0, "{outside:?}");
        }
        // Sharing part of a wall and one full edge, like a ledge on a rail:
        // close to the shared wall both sides are still inside.
        let ledge = cuboid(DVec3::new(10.0, 0.0, 6.0), DVec3::new(14.0, 10.0, 10.0));
        let wall = prepared(&joined(unit_box(0.0, 0.0, 0.0, 10.0), ledge));
        assert!(wall.is_closed());
        for inside in [[8.9, 4.5, 7.5], [10.1, 4.5, 7.5]] {
            assert!(depth(&wall, inside) > 0.4, "{inside:?}");
        }
        assert_eq!(depth(&wall, [10.5, 4.5, 3.0]), 0.0);
        // A hole in either body is still an open mesh.
        let mut open = joined(
            unit_box(0.0, 0.0, 0.0, 10.0),
            unit_box(10.0, 10.0, 0.0, 10.0),
        );
        open.triangles.pop();
        assert!(!prepared(&open).is_closed());
    }

    #[test]
    fn open_mesh_refuses_overlap_but_measures_distance() {
        let mut open = unit_box(0.0, 0.0, 0.0, 10.0);
        open.triangles.truncate(10); // remove the -x face
        let open = prepared(&open);
        assert!(!open.is_closed());
        let closed = prepared(&unit_box(0.0, 0.0, 0.0, 10.0));
        let p = pose([15.0, 0.0, 0.0]);
        assert!(matches!(
            overlap(&open, &Pose::IDENTITY, &closed, &p),
            Err(MeasureError::NotClosed { which: "a", .. })
        ));
        assert!(matches!(
            overlap(&closed, &p, &open, &Pose::IDENTITY),
            Err(MeasureError::NotClosed { which: "b", .. })
        ));
        let c = min_clearance(&open, &Pose::IDENTITY, &closed, &p).unwrap();
        assert!((c.distance - 5.0).abs() < 1e-9, "{c:?}");
        // Crossing is still found with an open mesh.
        let c = min_clearance(&open, &Pose::IDENTITY, &closed, &pose([8.0, 2.0, 2.0])).unwrap();
        assert_eq!(c.distance, 0.0);
    }

    #[test]
    fn budgeted_depth_matches_full_depth_on_a_small_mesh() {
        let a = prepared(&cuboid(DVec3::ZERO, DVec3::splat(10.0)));
        let overlapping = prepared(&cuboid(
            DVec3::new(8.0, 0.0, 0.0),
            DVec3::new(18.0, 10.0, 10.0),
        ));
        let full = overlap_depth(&a, &Pose::IDENTITY, &overlapping, &Pose::IDENTITY).unwrap();
        let sampled = budgeted_overlap_depth(
            &a,
            &Pose::IDENTITY,
            &overlapping,
            &Pose::IDENTITY,
            f64::INFINITY,
            &|| false,
        );
        assert!(
            (full - sampled).abs() < 1e-6,
            "full {full} sampled {sampled}"
        );
        assert!(sampled > 1.0);
        let apart = prepared(&cuboid(
            DVec3::new(30.0, 0.0, 0.0),
            DVec3::new(40.0, 10.0, 10.0),
        ));
        assert_eq!(
            budgeted_overlap_depth(&a, &Pose::IDENTITY, &apart, &Pose::IDENTITY, 0.01, &|| {
                false
            },),
            0.0
        );
    }

    #[test]
    fn crossing_estimate_is_not_used_as_a_depth_lower_bound() {
        // Every vertex and face centroid of either narrow slab is outside
        // the other; the overlap exists only along locally crossing walls.
        let x_slab = prepared(&cuboid(
            DVec3::new(-0.05, -5.0, -5.0),
            DVec3::new(0.05, 5.0, 5.0),
        ));
        let y_slab = prepared(&cuboid(
            DVec3::new(-5.0, -0.05, -5.0),
            DVec3::new(5.0, 0.05, 5.0),
        ));
        let exact = overlap_depth(&x_slab, &Pose::IDENTITY, &y_slab, &Pose::IDENTITY).unwrap();
        let rel = relative(&Pose::IDENTITY, &Pose::IDENTITY);
        let eps = tolerance(&x_slab, &y_slab);
        let x_faces = local_sample_faces(&x_slab, &y_slab, &rel, eps);
        let y_faces =
            sampled_crossing_faces(&x_slab, &y_slab, &rel, eps, &x_faces, &[], &|| false).unwrap();
        assert!(!y_faces.is_empty());
        let sampled = budgeted_overlap_depth(
            &x_slab,
            &Pose::IDENTITY,
            &y_slab,
            &Pose::IDENTITY,
            0.01,
            &|| false,
        );
        assert!(exact > 0.01, "exact depth {exact}");
        assert_eq!(sampled, 0.0);
        assert!(sampled <= exact, "{sampled} vs {exact}");
    }

    #[test]
    fn scorer_touching_boxes() {
        let scorer = MeshScorer::new(0.01);
        let a = unit_box(0.0, 0.0, 0.0, 10.0);
        let b = unit_box(0.0, 0.0, 0.0, 10.0);
        let (pen, area) = scorer.score(&a, &pose([10.0, 0.0, 0.0]), &b);
        assert_eq!(pen, 0.0);
        assert!((area - 100.0).abs() < 1e-9, "{area}");
        let (pen, _) = scorer.score(&a, &pose([9.0, 0.0, 0.0]), &b);
        assert!((pen - 1.0).abs() < 1e-9);
        let (pen, area) = scorer.score(&a, &pose([30.0, 0.0, 0.0]), &b);
        assert_eq!((pen, area), (0.0, 0.0));
        // Open fixed mesh still scores (estimate).
        let mut open = b.clone();
        open.triangles.truncate(10);
        let (pen, _) = scorer.score(&a, &pose([9.0, 0.0, 0.0]), &open);
        assert!(pen > 0.0);
        assert_eq!(scorer.cache.lock().unwrap().len(), 3);
    }

    #[test]
    fn bounded_penetration_preserves_threshold_decisions() {
        let scorer = MeshScorer::default();
        let a = unit_box(0.0, 0.0, 0.0, 10.0);
        let b = unit_box(0.0, 0.0, 0.0, 10.0);
        let limit = 0.01;
        for x in [30.0, 10.0, 9.995, 9.5, 0.0] {
            let at = pose([x, 0.0, 0.0]);
            let exact = scorer.penetration(&a, &at, &b);
            let bounded = scorer.penetration_up_to(&a, &at, &b, limit);
            if exact > limit {
                assert!(
                    bounded > limit && bounded <= exact,
                    "{x}: {bounded} vs {exact}"
                );
            } else {
                assert_eq!(bounded, exact);
            }
        }
    }

    #[test]
    fn deterministic() {
        let a = sphere(6.0, 16);
        let b = tube(0.0, 3.0, -4.0, 4.0, 40);
        let p = Pose::new(DQuat::from_rotation_x(0.3), DVec3::new(2.0, 1.0, 5.5));
        let run = || {
            let (pa, pb) = (prepared(&a), prepared(&b));
            (
                min_clearance(&pa, &Pose::IDENTITY, &pb, &p).unwrap(),
                overlap(&pa, &Pose::IDENTITY, &pb, &p).unwrap(),
                contact_area(&pa, &Pose::IDENTITY, &pb, &p, 0.5),
            )
        };
        let first = run();
        for _ in 0..3 {
            assert_eq!(run(), first);
        }
        assert!(first.1.surfaces_cross);
    }

    #[test]
    fn sphere_sphere_distance() {
        let a = prepared(&sphere(5.0, 24));
        let c = min_clearance(&a, &Pose::IDENTITY, &a, &pose([0.0, 0.0, 12.0])).unwrap();
        assert!((c.distance - 2.0).abs() < 1e-9, "{c:?}");
    }

    #[test]
    fn beam_fixture() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/requirements/mounting/beam.stl"
        );
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let mesh = Mesh::from_binary_stl(&bytes).expect("binary stl");
        let beam = prepared(&mesh);
        eprintln!(
            "beam.stl: {} triangles, closed = {}",
            beam.triangle_count(),
            beam.is_closed()
        );
        let size = beam.aabb.maxs - beam.aabb.mins;
        // Translated copy 10 mm clear of the end along the longest axis.
        let axis = if size.x >= size.y && size.x >= size.z {
            DVec3::X
        } else if size.y >= size.z {
            DVec3::Y
        } else {
            DVec3::Z
        };
        let gap = 10.0;
        let apart = Pose::new(DQuat::IDENTITY, axis * (size.dot(axis) + gap));
        let c = min_clearance(&beam, &Pose::IDENTITY, &beam, &apart).unwrap();
        assert!((c.distance - gap).abs() < 1e-6, "{c:?}");
        let touching = Pose::new(DQuat::IDENTITY, axis * size.dot(axis));
        let c = min_clearance(&beam, &Pose::IDENTITY, &beam, &touching).unwrap();
        assert!(c.distance < 1e-6, "{c:?}");
        // Same pose: identical copy.
        let c = min_clearance(&beam, &Pose::IDENTITY, &beam, &Pose::IDENTITY).unwrap();
        assert_eq!(c.distance, 0.0);
        if beam.is_closed() {
            let shifted = Pose::new(DQuat::IDENTITY, axis * (size.dot(axis) * 0.5));
            let o = overlap(&beam, &Pose::IDENTITY, &beam, &shifted).unwrap();
            assert!(o.overlaps(), "{o:?}");
            let o = overlap(&beam, &Pose::IDENTITY, &beam, &apart).unwrap();
            assert!(!o.overlaps(), "{o:?}");
            let o = overlap(&beam, &Pose::IDENTITY, &beam, &touching).unwrap();
            assert!(!o.overlaps(), "{o:?}");
        } else {
            assert!(overlap(&beam, &Pose::IDENTITY, &beam, &apart).is_err());
        }
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn large_meshes_are_fast() {
        let a = sphere(50.0, 160); // ~51k triangles
        let b = sphere(50.0, 160);
        let t0 = std::time::Instant::now();
        let (pa, pb) = (prepared(&a), prepared(&b));
        let built = t0.elapsed();
        let p = pose([103.0, 0.0, 0.0]);
        let t1 = std::time::Instant::now();
        let c = min_clearance(&pa, &Pose::IDENTITY, &pb, &p).unwrap();
        let t_clear = t1.elapsed();
        let t2 = std::time::Instant::now();
        let o = overlap(&pa, &Pose::IDENTITY, &pb, &pose([90.0, 0.0, 0.0])).unwrap();
        let t_over = t2.elapsed();
        let t3 = std::time::Instant::now();
        let area = contact_area(&pa, &Pose::IDENTITY, &pb, &pose([100.0, 0.0, 0.0]), 0.5);
        let t_area = t3.elapsed();
        eprintln!(
            "tris {} build {built:?} clearance {t_clear:?} ({}) overlap {t_over:?} ({}) area {t_area:?} ({area})",
            pa.triangle_count(),
            c.distance,
            o.depth
        );
    }
}
