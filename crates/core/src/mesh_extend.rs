//! Carry a face out to an edge or another face, replacing whatever lies in
//! between (a round, a chamfer, a ledge, a sliver) with a sharp corner.
//!
//! The face keeps its plane (optionally after being levelled with another face
//! first). The stop pick names a corner: the edge where the strip that lies
//! beyond the face meets the wall that closes it. Every vertex of that strip
//! moves, row by row along the strip's sweep, onto the line where the face's
//! plane meets the wall's plane, so the strip collapses to zero area and the
//! face meets the wall in a sharp corner. Faces that hold the strip's profile
//! (end caps, the wall itself) stay planar: their vertices slide inside them.
//! The collapsed faces are removed with the same collapse that closes a step.

use crate::mates::types::Mesh;
use crate::mesh_edit::{LevelTarget, MeshEditError};
use crate::mesh_step::commit_moves_collapsing;
use crate::mesh_surface::{drop_to_plane, edge_map, ensure_closed};
use glam::DVec3;
use std::collections::{HashMap, HashSet, VecDeque};

/// Facet normals this close (cosine) lie in one plane.
const COPLANAR_COS: f64 = 0.99999;
/// Two planes whose normals are this close (|cos|) are parallel.
const PARALLEL_COS: f64 = 0.9995;
/// A surface whose normal is this close to the sweep (|cos|) is an end cap,
/// not part of the strip.
const SWEEP_COS: f64 = 0.2;
/// Rows meet the corner line at least this squarely (|cos| of the sweep and
/// the line) for a row to map to one point of it.
const ROW_COS: f64 = 0.05;

fn reject<T>(message: String) -> Result<T, MeshEditError> {
    Err(MeshEditError::Rejected(message))
}

fn round3(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0 + 0.0;
    format!("{rounded}")
}

fn tuple(vector: DVec3) -> String {
    format!(
        "({}, {}, {})",
        round3(vector.x),
        round3(vector.y),
        round3(vector.z)
    )
}

fn degrees(cosine: f64) -> f64 {
    cosine.abs().min(1.0).acos().to_degrees()
}

fn volume(mesh: &Mesh) -> f64 {
    (0..mesh.triangles.len())
        .map(|t| {
            let [a, b, c] = mesh.corners(t);
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

struct Ctx<'a> {
    mesh: &'a Mesh,
    normals: Vec<DVec3>,
    edges: HashMap<(u32, u32), Vec<usize>>,
    noise: f64,
    /// How far a vertex may sit off a plane or line and still lie on it.
    tol: f64,
}

impl<'a> Ctx<'a> {
    fn new(mesh: &'a Mesh) -> Self {
        let (low, high, largest) = mesh.vertices.iter().fold(
            (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN), 0.0_f64),
            |(low, high, largest), p| {
                (
                    low.min(*p),
                    high.max(*p),
                    largest.max(p.abs().max_element()),
                )
            },
        );
        let diag = if mesh.vertices.is_empty() {
            0.0
        } else {
            (high - low).length()
        };
        let noise = (2e-7 * largest).max(1e-12);
        Self {
            mesh,
            normals: (0..mesh.triangles.len())
                .map(|t| mesh.cross(t).normalize_or_zero())
                .collect(),
            edges: edge_map(mesh),
            noise,
            tol: 1e-5 * diag + 32.0 * noise,
        }
    }

    fn point(&self, id: u32) -> DVec3 {
        self.mesh.vertices[id as usize]
    }

    fn centroid(&self, triangle: usize) -> DVec3 {
        let [a, b, c] = self.mesh.corners(triangle);
        (a + b + c) / 3.0
    }

    fn users(&self, a: u32, b: u32) -> &[usize] {
        self.edges
            .get(&(a.min(b), a.max(b)))
            .map_or(&[], Vec::as_slice)
    }

    /// The facet of the face through `point` with `normal`: the one lying in
    /// that plane, else (when the face has since moved) the nearest one that
    /// faces the same way.
    fn locate(&self, point: DVec3, normal: DVec3) -> Option<usize> {
        let facing: Vec<usize> = (0..self.mesh.triangles.len())
            .filter(|&t| self.normals[t].dot(normal) >= 0.999)
            .collect();
        let nearest = |list: &mut dyn Iterator<Item = usize>| {
            list.min_by(|&l, &r| {
                (self.centroid(l) - point)
                    .length()
                    .total_cmp(&(self.centroid(r) - point).length())
            })
        };
        nearest(
            &mut facing
                .iter()
                .copied()
                .filter(|&t| (self.centroid(t) - point).dot(normal).abs() <= self.tol),
        )
        .or_else(|| nearest(&mut facing.iter().copied()))
    }

    /// The triangles connected to `seed` in its plane: a face.
    fn flat_patch(&self, seed: usize) -> HashSet<usize> {
        let d = self.normals[seed];
        let origin = self.centroid(seed);
        let mut patch = HashSet::from([seed]);
        let mut queue = VecDeque::from([seed]);
        while let Some(t) = queue.pop_front() {
            let tri = self.mesh.triangles[t];
            for k in 0..3 {
                for &other in self.users(tri[k], tri[(k + 1) % 3]) {
                    if !patch.contains(&other)
                        && self.normals[other].dot(d) >= COPLANAR_COS
                        && (self.centroid(other) - origin).dot(d).abs() <= self.tol
                    {
                        patch.insert(other);
                        queue.push_back(other);
                    }
                }
            }
        }
        patch
    }

    fn area(&self, triangles: &HashSet<usize>) -> f64 {
        triangles.iter().map(|&t| self.mesh.area(t)).sum()
    }

    /// The edges of a face's border, directed as its triangles wind them.
    fn border(&self, patch: &HashSet<usize>) -> Vec<(u32, u32)> {
        let mut sorted: Vec<usize> = patch.iter().copied().collect();
        sorted.sort_unstable();
        let mut found = Vec::new();
        for t in sorted {
            let tri = self.mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                if self.users(a, b).iter().any(|u| !patch.contains(u)) {
                    found.push((a, b));
                }
            }
        }
        found
    }

    /// The vertex of the mesh at `point`, if there is one.
    fn vertex_at(&self, point: DVec3) -> Option<u32> {
        (0..self.mesh.vertices.len() as u32)
            .filter(|&id| self.point(id).distance(point) <= 4.0 * self.tol)
            .min_by(|&l, &r| {
                self.point(l)
                    .distance(point)
                    .total_cmp(&self.point(r).distance(point))
            })
    }
}

/// What the stop pick came to: an edge to try, with the wall it must be the
/// foot of when the pick was the wall itself.
struct Candidate {
    a: u32,
    b: u32,
    wall: Option<HashSet<usize>>,
}

/// Everything measured about one corner to extend to.
struct Plan {
    /// Triangles of the strip between the face and the wall.
    region: HashSet<usize>,
    wall_normal: DVec3,
    /// The sweep direction of the strip (rows are perpendicular to it).
    sweep: DVec3,
    /// A point on the line where the face's plane meets the wall's.
    corner_point: DVec3,
    /// Direction of that line (unit).
    corner_dir: DVec3,
}

/// Bring the face onto another face's or edge's level first, the way
/// make_mesh_flush does. `None` when it is already level. Otherwise the
/// edited mesh, a reading and where the picked point lies on the new face.
fn level_first(
    mesh: &Mesh,
    tol: f64,
    face_point: DVec3,
    face_normal: DVec3,
    target: &LevelTarget,
) -> Result<Option<(Mesh, String, DVec3)>, MeshEditError> {
    match target {
        LevelTarget::Edge { .. } => {
            let (edited, reading) = crate::mesh_flush::level_end(
                mesh,
                face_point.to_array(),
                face_normal.to_array(),
                target,
            )?;
            Ok(Some((edited, reading, face_point)))
        }
        LevelTarget::Face { point, normal } => {
            let plane_point = DVec3::from_array(*point);
            let plane_normal = DVec3::from_array(*normal).normalize();
            let alignment = face_normal.dot(plane_normal).abs();
            if alignment > 0.25 && alignment < 0.9 {
                let (edited, reading) = crate::mesh_flush::level_end(
                    mesh,
                    face_point.to_array(),
                    face_normal.to_array(),
                    target,
                )?;
                return Ok(Some((edited, reading, face_point)));
            }
            let height = (face_point - plane_point).dot(plane_normal);
            if height.abs() <= tol {
                return Ok(None);
            }
            let toward = if height > 0.0 {
                plane_normal
            } else {
                -plane_normal
            };
            // A plane that is really axis-aligned must be handed over exactly so.
            let toward = [DVec3::X, DVec3::Y, DVec3::Z]
                .into_iter()
                .flat_map(|axis| [axis, -axis])
                .find(|axis| (toward - *axis).length() < 1e-6)
                .unwrap_or(toward);
            let short_pad = alignment >= 0.9 && face_normal.dot(plane_point - face_point) > 0.0;
            let reading = format!(
                "Levelled the face {} mm {} the reference plane first.",
                round3(height.abs()),
                if height > 0.0 { "down onto" } else { "up onto" }
            );
            match drop_to_plane(
                mesh,
                plane_point.to_array(),
                toward.to_array(),
                face_point.to_array(),
            ) {
                Ok(edited) => {
                    let landed = face_point - toward * (face_point - plane_point).dot(toward);
                    Ok(Some((edited, reading, landed)))
                }
                Err(error)
                    if short_pad
                        && error
                            .to_string()
                            .contains("no faces connect it to the plane") =>
                {
                    let (edited, reading) = crate::mesh_flush::level_end(
                        mesh,
                        face_point.to_array(),
                        face_normal.to_array(),
                        target,
                    )?;
                    Ok(Some((edited, reading, face_point)))
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// The edges to try as the foot of the corner, best first.
fn candidates(
    ctx: &Ctx<'_>,
    face: &HashSet<usize>,
    normal: DVec3,
    direction: DVec3,
    pick: DVec3,
    stop: &LevelTarget,
) -> Result<Vec<Candidate>, MeshEditError> {
    // An edge that runs across the extension, in or near the face's plane,
    // can be the foot of a corner; one that runs along it cannot.
    let across = |a: u32, b: u32| {
        let along = (ctx.point(b) - ctx.point(a)).normalize_or_zero();
        along != DVec3::ZERO
            && along.dot(normal).abs() <= SWEEP_COS
            && along.dot(direction).abs() <= 0.5
    };
    match stop {
        LevelTarget::Edge { start, end } => {
            let (start, end) = (DVec3::from_array(*start), DVec3::from_array(*end));
            let (Some(a), Some(b)) = (ctx.vertex_at(start), ctx.vertex_at(end)) else {
                return reject(
                    "the stop edge does not match an edge of the current mesh; pick it again"
                        .into(),
                );
            };
            if a == b {
                return reject("the stop edge has no length".into());
            }
            Ok(vec![Candidate { a, b, wall: None }])
        }
        LevelTarget::Face {
            point,
            normal: stop_normal,
        } => {
            let point = DVec3::from_array(*point);
            let stop_normal = DVec3::from_array(*stop_normal).normalize();
            let Some(seed) = ctx.locate(point, stop_normal) else {
                return reject(format!(
                    "no facet of the current mesh lies on the stop face near {}; pick it again",
                    tuple(point)
                ));
            };
            let patch = ctx.flat_patch(seed);
            if patch.iter().any(|t| face.contains(t)) {
                return reject(
                    "the stop face is the picked face itself; pick the face or edge it should reach"
                        .into(),
                );
            }
            let border = ctx.border(&patch);
            let parallel = ctx.normals[seed].dot(normal).abs() >= PARALLEL_COS;
            if parallel {
                // The boundary edge farthest along the extension: the corner
                // is where this face ends and the wall beyond it begins.
                let far = border
                    .iter()
                    .copied()
                    .filter(|&(a, b)| across(a, b))
                    .max_by(|&(a, b), &(c, d)| {
                        let mid = |p: u32, q: u32| (ctx.point(p) + ctx.point(q)).dot(direction);
                        mid(a, b).total_cmp(&mid(c, d))
                    });
                let Some((a, b)) = far else {
                    return reject(format!(
                        "the stop face ({} mm², normal {}) has no boundary edge that runs across the extension",
                        round3(ctx.area(&patch)),
                        tuple(ctx.normals[seed])
                    ));
                };
                Ok(vec![Candidate { a, b, wall: None }])
            } else {
                // The wall itself: its boundary edges nearest the face.
                let mut near: Vec<((u32, u32), f64)> = border
                    .iter()
                    .copied()
                    .filter(|&(a, b)| across(a, b))
                    .map(|(a, b)| {
                        let (p, q) = (ctx.point(a), ctx.point(b));
                        let along = q - p;
                        let at = if along.length_squared() > 0.0 {
                            ((pick - p).dot(along) / along.length_squared()).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        ((a, b), (p + along * at).distance(pick))
                    })
                    .collect();
                near.sort_by(|l, r| l.1.total_cmp(&r.1));
                if near.is_empty() {
                    return reject(format!(
                        "the stop face ({} mm², normal {}) has no boundary edge that runs across the extension",
                        round3(ctx.area(&patch)),
                        tuple(ctx.normals[seed])
                    ));
                }
                Ok(near
                    .into_iter()
                    .take(8)
                    .map(|((a, b), _)| Candidate {
                        a,
                        b,
                        wall: Some(patch.clone()),
                    })
                    .collect())
            }
        }
    }
}

/// Measure the corner at one candidate edge: the wall, the strip between it
/// and the face, and the line where the face's plane meets the wall's.
fn attempt(
    ctx: &Ctx<'_>,
    face: &HashSet<usize>,
    origin: DVec3,
    normal: DVec3,
    direction: DVec3,
    candidate: &Candidate,
) -> Result<Plan, String> {
    let Candidate { a, b, wall } = candidate;
    let users = ctx.users(*a, *b);
    if users.len() != 2 {
        return Err("the stop edge is open or non-manifold".into());
    }
    let (la, lb) = (ctx.point(*a), ctx.point(*b));
    let middle = (la + lb) / 2.0;
    let parallel = |t: usize| ctx.normals[t].dot(normal).abs() >= PARALLEL_COS;
    // Which of the two faces at the edge is the wall, and which the strip.
    let (wall_triangle, strip_triangle) = match wall {
        Some(patch) => match (patch.contains(&users[0]), patch.contains(&users[1])) {
            (true, false) => (users[0], users[1]),
            (false, true) => (users[1], users[0]),
            _ => return Err("the stop edge is not on the wall face's border".into()),
        },
        None => {
            let toward = |t: usize| (ctx.centroid(t) - middle).dot(direction);
            let (first, second) = (users[0], users[1]);
            match (parallel(first), parallel(second)) {
                (true, true) => {
                    return Err(format!(
                        "both faces at the stop edge near {} are parallel to the picked face, so there is no wall to meet",
                        tuple(middle)
                    ));
                }
                (true, false) => (second, first),
                (false, true) => (first, second),
                (false, false) => {
                    if toward(first) <= toward(second) {
                        (second, first)
                    } else {
                        (first, second)
                    }
                }
            }
        }
    };
    let wall_normal = ctx.normals[wall_triangle];
    let cosine = wall_normal.dot(normal);
    if cosine.abs() >= PARALLEL_COS {
        return Err(format!(
            "the picked face (normal {}) and the wall beyond the stop (normal {}) are parallel ({:.2} degrees apart): their planes never meet, so there is no corner to extend to",
            tuple(normal),
            tuple(wall_normal),
            degrees(cosine)
        ));
    }
    if face.contains(&strip_triangle) {
        return Err(
            "the picked face already reaches the stop: it meets the wall along that edge".into(),
        );
    }
    let sweep0 = (lb - la).normalize_or_zero();
    if sweep0 == DVec3::ZERO {
        return Err("the stop edge has no length".into());
    }
    if sweep0.dot(normal).abs() > SWEEP_COS {
        return Err(format!(
            "the stop edge near {} runs {:.1} degrees out of the picked face's plane, so the strip beyond the face is not a sweep parallel to it",
            tuple(middle),
            degrees(sweep0.dot(normal))
        ));
    }
    // The straight run the stop edge belongs to: collinear edges joined end to end.
    let line_gap = |p: DVec3| ((p - la) - sweep0 * (p - la).dot(sweep0)).length();
    let line_tol = 4.0 * ctx.tol;
    let mut at_vertex: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for &(p, q) in ctx.edges.keys() {
        if line_gap(ctx.point(p)) <= line_tol && line_gap(ctx.point(q)) <= line_tol {
            at_vertex.entry(p).or_default().push((p, q));
            at_vertex.entry(q).or_default().push((p, q));
        }
    }
    let mut chain: HashSet<(u32, u32)> = HashSet::from([(*a.min(b), *a.max(b))]);
    let mut queue: VecDeque<u32> = VecDeque::from([*a, *b]);
    while let Some(vertex) = queue.pop_front() {
        for &(p, q) in at_vertex.get(&vertex).into_iter().flatten() {
            if chain.insert((p, q)) {
                queue.push_back(if p == vertex { q } else { p });
            }
        }
    }
    let in_wall = |t: usize| {
        ctx.normals[t].dot(wall_normal) >= 0.99
            && ctx.mesh.triangles[t]
                .iter()
                .all(|&id| (ctx.point(id) - la).dot(wall_normal).abs() <= line_tol)
    };
    // Only the part of the run where the wall meets a strip is a stop.
    let stops: Vec<(u32, u32)> = chain
        .iter()
        .copied()
        .filter(|&(p, q)| {
            let users = ctx.users(p, q);
            users.len() == 2 && users.iter().filter(|&&t| in_wall(t)).count() == 1
        })
        .collect();
    if stops.is_empty() {
        return Err("the stop edge is not where a wall meets the strip".into());
    }
    let extent = stops
        .iter()
        .flat_map(|&(p, q)| [p, q])
        .map(|id| ctx.point(id).dot(sweep0))
        .fold((f64::MAX, f64::MIN), |(lo, hi), value| {
            (lo.min(value), hi.max(value))
        });
    let within = |t: usize| {
        ctx.mesh.triangles[t].iter().all(|&id| {
            let along = ctx.point(id).dot(sweep0);
            along >= extent.0 - line_tol && along <= extent.1 + line_tol
        })
    };
    let swept = |t: usize| {
        ctx.normals[t] != DVec3::ZERO
            && ctx.normals[t].dot(sweep0).abs() < SWEEP_COS
            && !in_wall(t)
            && within(t)
    };
    // The strip: from the stop edges back toward the face, over faces that
    // run along the sweep. End caps, the wall and the face bound it.
    let mut region: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut touches_face = false;
    for &(p, q) in &stops {
        for &t in ctx.users(p, q) {
            if face.contains(&t) {
                return Err(
                    "the picked face already reaches the stop: it meets the wall along that edge"
                        .into(),
                );
            }
            if !in_wall(t) && swept(t) && region.insert(t) {
                queue.push_back(t);
            }
        }
    }
    if region.is_empty() {
        return Err(format!(
            "no strip runs from the stop edge near {} back toward the picked face: the faces beside the wall there are end caps or leave the stop's extent",
            tuple(middle)
        ));
    }
    while let Some(t) = queue.pop_front() {
        let tri = ctx.mesh.triangles[t];
        for k in 0..3 {
            for &other in ctx.users(tri[k], tri[(k + 1) % 3]) {
                if other == t || region.contains(&other) {
                    continue;
                }
                if face.contains(&other) {
                    touches_face = true;
                    continue;
                }
                if swept(other) {
                    region.insert(other);
                    queue.push_back(other);
                }
            }
        }
    }
    if !touches_face {
        return Err(format!(
            "the strip beside the stop edge near {} ({} triangles) never reaches the picked face: the surface in between is not one sweep this edit can map row by row",
            tuple(middle),
            region.len()
        ));
    }
    // The strip must leave the face toward the stop, not wrap around to the
    // face's other sides.
    for &t in &region {
        let tri = ctx.mesh.triangles[t];
        for k in 0..3 {
            let (p, q) = (tri[k], tri[(k + 1) % 3]);
            for &u in ctx.users(p, q).iter().filter(|u| face.contains(u)) {
                let along = (ctx.point(q) - ctx.point(p)).normalize_or_zero();
                let inward = ctx.centroid(u) - (ctx.point(p) + ctx.point(q)) / 2.0;
                let outward = (-(inward - along * inward.dot(along))).normalize_or_zero();
                if outward.dot(direction) < 0.1 {
                    return Err(format!(
                        "the strip beside the stop edge near {} also meets the picked face on a side that faces away from the stop (near {}), so it is not the strip between the face and the stop",
                        tuple(middle),
                        tuple((ctx.point(p) + ctx.point(q)) / 2.0)
                    ));
                }
            }
        }
    }
    // The sweep as the face's own end edge runs: the edges the strip shares
    // with the face.
    let mut sweep = DVec3::ZERO;
    for &t in &region {
        let tri = ctx.mesh.triangles[t];
        for k in 0..3 {
            let (p, q) = (tri[k], tri[(k + 1) % 3]);
            if ctx.users(p, q).iter().any(|u| face.contains(u)) {
                let along = ctx.point(q) - ctx.point(p);
                sweep += if along.dot(sweep0) < 0.0 {
                    -along
                } else {
                    along
                };
            }
        }
    }
    let sweep = sweep.normalize_or_zero();
    if sweep == DVec3::ZERO || sweep.dot(sweep0).abs() < 0.9 {
        return Err(format!(
            "the face's end edge runs {:.1} degrees away from the stop edge, so the strip between them is not a straight sweep this edit can map row by row",
            if sweep == DVec3::ZERO {
                90.0
            } else {
                degrees(sweep.dot(sweep0))
            }
        ));
    }
    if let Some(&bad) = region
        .iter()
        .find(|&&t| ctx.normals[t].dot(sweep).abs() >= SWEEP_COS)
    {
        return Err(format!(
            "the strip between the face and the stop has a surface with normal {} that does not run along its sweep {}",
            tuple(ctx.normals[bad]),
            tuple(sweep)
        ));
    }
    // The corner: the face's plane meets the wall's.
    let corner = normal.cross(wall_normal);
    let corner_dir = corner.normalize();
    if sweep.dot(corner_dir).abs() < ROW_COS {
        return Err(format!(
            "the corner line {} lies within {:.1} degrees of the rows of the strip, so a row does not meet it at one point",
            tuple(corner_dir),
            degrees(sweep.dot(corner_dir))
        ));
    }
    let plane_offset = normal.dot(origin);
    let wall_offset = wall_normal.dot(la);
    let corner_point = (wall_normal.cross(corner) * plane_offset
        + corner.cross(normal) * wall_offset)
        / corner.length_squared();
    Ok(Plan {
        region,
        wall_normal,
        sweep,
        corner_point,
        corner_dir,
    })
}

/// Carry the face through `face_point` with `face_normal` out to `stop`.
pub(crate) fn extend_face(
    mesh: &Mesh,
    face_point: [f64; 3],
    face_normal: [f64; 3],
    stop: &LevelTarget,
    level_with: Option<&LevelTarget>,
) -> Result<(Mesh, String), MeshEditError> {
    ensure_closed(mesh)?;
    let face_point = DVec3::from_array(face_point);
    let face_normal = DVec3::from_array(face_normal).normalize();
    let first = Ctx::new(mesh);
    if first.locate(face_point, face_normal).is_none() {
        return reject(format!(
            "no facet of the current mesh lies on the picked face near {}; pick the face again",
            tuple(face_point)
        ));
    }
    // Which way to extend: from the face toward the stop pick, in the face's plane.
    let stop_at = match stop {
        LevelTarget::Face { point, .. } => DVec3::from_array(*point),
        LevelTarget::Edge { start, end } => {
            (DVec3::from_array(*start) + DVec3::from_array(*end)) / 2.0
        }
    };
    let toward = stop_at - face_point;
    let toward = toward - face_normal * toward.dot(face_normal);
    if toward.length() <= first.tol {
        return reject(
            "the stop pick lies straight above or below the picked face, so there is no direction to extend it in; pick the face or edge it should be carried out to"
                .into(),
        );
    }
    let direction0 = toward.normalize();

    let leveled = match level_with {
        Some(target) => level_first(mesh, first.tol, face_point, face_normal, target)?,
        None => None,
    };
    let (base, level_note, pick) = match &leveled {
        Some((edited, reading, pick)) => (edited, format!("{reading} "), *pick),
        None => (mesh, String::new(), face_point),
    };
    let ctx = Ctx::new(base);
    let Some(seed) = ctx.locate(pick, face_normal) else {
        return reject(
            "the picked face is no longer there after levelling it; pick it again".into(),
        );
    };
    let face = ctx.flat_patch(seed);
    let normal = ctx.normals[seed];
    let origin = ctx.centroid(seed);
    let direction = (direction0 - normal * direction0.dot(normal)).normalize_or_zero();
    if direction == DVec3::ZERO {
        return reject("the extension direction lies along the picked face's normal".into());
    }
    let face_area = ctx.area(&face);

    let tries = candidates(&ctx, &face, normal, direction, pick, stop)?;
    let mut failures: Vec<String> = Vec::new();
    let mut found: Option<Plan> = None;
    for candidate in &tries {
        match attempt(&ctx, &face, origin, normal, direction, candidate) {
            Ok(plan) => {
                found = Some(plan);
                break;
            }
            Err(why) => failures.push(why),
        }
    }
    let Some(plan) = found else {
        return reject(format!(
            "cannot extend the picked face ({} mm², normal {}) to the stop: {}",
            round3(face_area),
            tuple(normal),
            failures.first().cloned().unwrap_or_default()
        ));
    };

    // Every vertex of the strip moves, in its own row, onto the corner line.
    let mut vertices: Vec<u32> = plan
        .region
        .iter()
        .flat_map(|&t| ctx.mesh.triangles[t])
        .collect();
    vertices.sort_unstable();
    vertices.dedup();
    let along = plan.sweep.dot(plan.corner_dir);
    let base_row = plan.sweep.dot(plan.corner_point);
    let mut moved: HashMap<u32, DVec3> = HashMap::new();
    let mut reach = 0.0_f64;
    let mut farthest = 0.0_f64;
    for &id in &vertices {
        let p = ctx.point(id);
        let row = plan.sweep.dot(p);
        let target = plan.corner_point + plan.corner_dir * ((row - base_row) / along);
        let shift = target - p;
        farthest = farthest.max(shift.length());
        if shift.dot(direction).abs() > reach.abs() {
            reach = shift.dot(direction);
        }
        if shift.length() > 2.0 * ctx.noise {
            moved.insert(id, target);
        }
    }
    if moved.is_empty() {
        return reject(format!(
            "the picked face ({} mm²) already meets the wall at the stop (within {} mm)",
            round3(face_area),
            round3(2.0 * ctx.noise)
        ));
    }
    let strip_triangles = plan.region.len();
    let edited = commit_moves_collapsing(
        base,
        moved,
        &format!(
            "extending the picked face {} mm to the stop",
            round3(reach.abs())
        ),
    )?;

    let before = volume(base);
    let delta = (volume(&edited) - before) * if before < 0.0 { -1.0 } else { 1.0 };
    let material = if delta.abs() <= 1e-9 * before.abs().max(1e-12) {
        "The volume is unchanged.".to_string()
    } else if delta > 0.0 {
        format!("Added about {} mm³ of material.", round3(delta))
    } else {
        format!("Removed about {} mm³ of material.", round3(-delta))
    };
    let reading = format!(
        "{level_note}Extended the face (normal {}, {} mm²) {} {} mm along {} until it meets the wall (normal {}) in a sharp corner, replacing the {} triangles of the surface in between (the strip moved by up to {} mm). {material}",
        tuple(normal),
        round3(face_area),
        if reach >= 0.0 { "by" } else { "back by" },
        round3(reach.abs()),
        tuple(direction),
        tuple(plan.wall_normal),
        strip_triangles,
        round3(farthest),
    );
    Ok((edited, reading))
}
