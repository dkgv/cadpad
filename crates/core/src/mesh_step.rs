//! Close a step: a small face where two swept surfaces fail to line up.
//!
//! Two surfaces run through the face roughly along its normal (a rounded edge
//! swept along Y whose profile changes slightly at Y = 5, two flats of
//! different height). Its border splits into the outline it shares with the
//! surface in front of it, the outline it shares with the surface behind it,
//! and wall pieces where a plane runs straight through (the same plane lies on
//! both sides). The shorter side, or the one `keep` does not name, conforms:
//! the vertices of its outline move, inside the face's plane, onto the other
//! outline, and every row of that surface along its sweep moves with them so it
//! stays a straight sweep. The face is then removed and the seam stitched, so
//! it ends with zero area and the mesh stays closed.

use crate::mates::types::Mesh;
use crate::mesh_edit::MeshEditError;
use crate::mesh_move_edge::crossings;
use crate::mesh_surface::{
    WELD, edge_map, ensure_closed, new_folds, repair_collapsed, repair_folds, retriangulate_planes,
    vertex_triangles,
};
use glam::DVec3;
use std::collections::{HashMap, HashSet, VecDeque};

/// A surface whose normal is this close to the face's plane (|cos| to the
/// face's normal) runs through it.
const SWEEP_COS: f64 = 0.2;
/// Facet normals this close (cosine) lie in one plane.
const COPLANAR_COS: f64 = 0.99999;
/// The shorter side is comparable to the longer one at this share of it.
const COMPARABLE: f64 = 0.5;
/// A mismatch up to this share of the shorter sweep reads as surfaces that
/// fail to line up; a larger one is a shoulder, a ledge or a design step.
const MISMATCH_RATIO: f64 = 0.2;
/// The message every "this face is not a step" refusal contains.
pub(crate) const NOT_A_STEP: &str = "is not a step";

fn reject<T>(message: String) -> Result<T, MeshEditError> {
    Err(MeshEditError::Rejected(message))
}

fn not_a_step<T>(why: String) -> Result<T, MeshEditError> {
    reject(format!("The picked face {NOT_A_STEP}: {why}"))
}

fn num(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0 + 0.0;
    format!("{rounded}")
}

fn tuple(vector: DVec3) -> String {
    format!("({}, {}, {})", num(vector.x), num(vector.y), num(vector.z))
}

fn closest_on_segment(p: DVec3, a: DVec3, b: DVec3) -> DVec3 {
    let ab = b - a;
    let length2 = ab.length_squared();
    if length2 <= 0.0 {
        return a;
    }
    a + ab * ((p - a).dot(ab) / length2).clamp(0.0, 1.0)
}

/// One border edge of the face, directed as the face's triangle winds it.
#[derive(Clone, Copy)]
struct BorderEdge {
    a: u32,
    b: u32,
    /// The triangle across the edge.
    neighbor: usize,
    /// 0 in front of the face (along its normal), 1 behind it.
    side: usize,
    /// A plane that runs straight through the face: the same plane lies on
    /// the other side of it.
    wall: bool,
}

/// What the face is, measured on one mesh.
pub(crate) struct Analysis {
    patch: HashSet<usize>,
    /// The face's outward unit normal.
    normal: DVec3,
    /// A point on the face's plane.
    origin: DVec3,
    area: f64,
    border: Vec<BorderEdge>,
    /// Per side, the outline's vertices.
    outline: [Vec<u32>; 2],
    /// Per side, the vertices of its swept surface (outline included).
    region: [Vec<u32>; 2],
    /// Per side, how far its surface runs along the sweep.
    length: [f64; 2],
    /// Per side, the box of its surface.
    bounds: [(DVec3, DVec3); 2],
}

impl Analysis {
    fn side_name(&self, side: usize) -> String {
        let (low, high) = self.bounds[side];
        let axis = (0..3).find(|&i| (self.normal[i].abs() - 1.0).abs() < 1e-6);
        match axis {
            Some(i) => {
                let name = ['X', 'Y', 'Z'][i];
                format!("{name} {}–{} mm", num(low[i]), num(high[i]))
            }
            None => {
                let (lo, hi) = (low.dot(self.normal), high.dot(self.normal));
                format!(
                    "{}–{} mm along {}",
                    num(lo.min(hi)),
                    num(lo.max(hi)),
                    tuple(self.normal)
                )
            }
        }
    }
}

/// The face's plan: who conforms, where each outline vertex goes.
pub(crate) struct Plan {
    /// The side that conforms.
    x: usize,
    targets: Vec<(u32, DVec3)>,
    /// Largest distance, across the surface, between the two outlines.
    gap: f64,
    /// The conforming surface sits outside the other one.
    outside: bool,
    /// The two sides run comparable distances, so no side was chosen by length.
    comparable: bool,
}

pub(crate) struct Ctx<'a> {
    mesh: &'a Mesh,
    normals: Vec<DVec3>,
    fans: Vec<Vec<usize>>,
    edges: HashMap<(u32, u32), Vec<usize>>,
    neighbors: Vec<Vec<u32>>,
    /// Rounding noise of the coordinates (STL stores f32).
    noise: f64,
    diag: f64,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(mesh: &'a Mesh) -> Self {
        let edges = edge_map(mesh);
        let mut neighbors = vec![Vec::new(); mesh.vertices.len()];
        for &(a, b) in edges.keys() {
            neighbors[a as usize].push(b);
            neighbors[b as usize].push(a);
        }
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
        Self {
            mesh,
            normals: (0..mesh.triangles.len())
                .map(|index| mesh.cross(index).normalize_or_zero())
                .collect(),
            fans: vertex_triangles(mesh),
            edges,
            neighbors,
            noise: (2e-7 * largest).max(1e-12),
            diag,
        }
    }

    fn point(&self, id: u32) -> DVec3 {
        self.mesh.vertices[id as usize]
    }

    fn centroid(&self, triangle: usize) -> DVec3 {
        let [a, b, c] = self.mesh.corners(triangle);
        (a + b + c) / 3.0
    }

    /// Which side of the face's plane a triangle lies on, when it leaves it.
    fn side_of(&self, triangle: usize, origin: DVec3, normal: DVec3) -> Option<usize> {
        let far = self.mesh.triangles[triangle]
            .iter()
            .map(|&id| (self.point(id) - origin).dot(normal))
            .max_by(|l, r| l.abs().total_cmp(&r.abs()))?;
        (far.abs() > 8.0 * self.noise).then_some(usize::from(far < 0.0))
    }

    /// The face a triangle belongs to: the triangles connected to it in one plane.
    fn flat_patch(&self, seed: usize) -> HashSet<usize> {
        let d = self.normals[seed];
        let origin = self.centroid(seed);
        let plane_tol = 1e-5 * self.diag + 32.0 * self.noise;
        let mut patch = HashSet::from([seed]);
        let mut queue = VecDeque::from([seed]);
        while let Some(t) = queue.pop_front() {
            let tri = self.mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                for &other in &self.edges[&(a.min(b), a.max(b))] {
                    if !patch.contains(&other)
                        && self.normals[other].dot(d) >= COPLANAR_COS
                        && (self.centroid(other) - origin).dot(d).abs() <= plane_tol
                    {
                        patch.insert(other);
                        queue.push_back(other);
                    }
                }
            }
        }
        patch
    }

    /// Measure the face at `point` with `normal`.
    pub(crate) fn analyze(&self, point: DVec3, normal: DVec3) -> Result<Analysis, MeshEditError> {
        let mesh = self.mesh;
        let normal = normal.normalize_or_zero();
        if normal == DVec3::ZERO || !point.is_finite() {
            return reject("the picked face has no point or normal".into());
        }
        let seed_tol = 1e-5 * self.diag + 32.0 * self.noise;
        let Some(seed) = (0..mesh.triangles.len())
            .filter(|&t| {
                self.normals[t].dot(normal) >= 0.999
                    && (self.centroid(t) - point).dot(normal).abs() <= seed_tol
            })
            .min_by(|&l, &r| {
                (self.centroid(l) - point)
                    .length()
                    .total_cmp(&(self.centroid(r) - point).length())
            })
        else {
            return reject("no face of the mesh lies at the picked point".into());
        };
        let d = self.normals[seed];
        let origin = self.centroid(seed);
        // The face: triangles connected in one plane.
        let patch = self.flat_patch(seed);
        let area: f64 = patch.iter().map(|&t| mesh.area(t)).sum();
        let mut sorted: Vec<usize> = patch.iter().copied().collect();
        sorted.sort_unstable();
        let mut border = Vec::new();
        for &t in &sorted {
            let tri = mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let users = &self.edges[&(a.min(b), a.max(b))];
                if users.len() != 2 {
                    return reject(
                        "the mesh is open or non-manifold along the picked face's border".into(),
                    );
                }
                let neighbor = if users[0] == t { users[1] } else { users[0] };
                if patch.contains(&neighbor) {
                    continue;
                }
                border.push(BorderEdge {
                    a,
                    b,
                    neighbor,
                    side: 0,
                    wall: false,
                });
            }
        }
        if border.is_empty() {
            return not_a_step("it has no border".into());
        }
        let level = 8.0 * self.noise;
        for edge in &mut border {
            let n = self.normals[edge.neighbor];
            if n.dot(d).abs() > SWEEP_COS {
                return not_a_step(format!(
                    "the surface across its border near {} has normal {}, {:.0} degrees off the face's own plane, so it does not run through the face",
                    tuple(self.point(edge.a)),
                    tuple(n),
                    n.dot(d).abs().min(1.0).asin().to_degrees()
                ));
            }
            let opposite = mesh.triangles[edge.neighbor]
                .iter()
                .copied()
                .find(|&id| id != edge.a && id != edge.b)
                .unwrap_or(edge.a);
            let offset = (self.point(opposite) - origin).dot(d);
            if offset.abs() <= level {
                return not_a_step("a surface beside it lies in its own plane".into());
            }
            edge.side = usize::from(offset < 0.0);
        }
        // A wall: the plane across the border continues on the other side of
        // the face, touching the same corner.
        let plane_off = 64.0 * self.noise;
        for index in 0..border.len() {
            let edge = border[index];
            let plane = self.normals[edge.neighbor];
            let at = self.point(edge.a);
            border[index].wall = [edge.a, edge.b]
                .iter()
                .flat_map(|&id| self.fans[id as usize].iter().copied())
                .any(|t| {
                    t != edge.neighbor
                        && !patch.contains(&t)
                        && self.normals[t].dot(plane) >= COPLANAR_COS
                        && mesh.triangles[t]
                            .iter()
                            .all(|&id| (self.point(id) - at).dot(plane).abs() <= plane_off)
                        && self.side_of(t, origin, d) == Some(1 - edge.side)
                });
        }
        let mut outline: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
        for edge in border.iter().filter(|edge| !edge.wall) {
            for id in [edge.a, edge.b] {
                if !outline[edge.side].contains(&id) {
                    outline[edge.side].push(id);
                }
            }
        }
        for side in 0..2 {
            outline[side].sort_unstable();
        }
        let names = ["in front of it", "behind it"];
        for side in 0..2 {
            if outline[side].is_empty() {
                return not_a_step(format!(
                    "no surface of its own lies {}: everything along its border is on the other side, or a plane that runs straight through, so there is nothing to line up with",
                    names[side]
                ));
            }
        }
        let mut region: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
        let mut length = [0.0_f64; 2];
        let mut bounds = [(DVec3::splat(f64::MAX), DVec3::splat(f64::MIN)); 2];
        for side in 0..2 {
            let found = self.swept_region(side, &border, &outline[side], &patch, d, origin);
            for &id in outline[side].iter().chain(&found) {
                let p = self.point(id);
                bounds[side].0 = bounds[side].0.min(p);
                bounds[side].1 = bounds[side].1.max(p);
                length[side] = length[side].max((p - origin).dot(d).abs());
            }
            if length[side] <= 4.0 * self.noise {
                return not_a_step(format!(
                    "the surface {} has no triangle running along the face's normal, so it is not swept through the face",
                    names[side]
                ));
            }
            region[side] = found;
        }
        Ok(Analysis {
            patch,
            normal: d,
            origin,
            area,
            border,
            outline,
            region,
            length,
            bounds,
        })
    }

    /// The outline segments of one side, flattened into the face's plane.
    fn outline_segments(
        &self,
        side: usize,
        border: &[BorderEdge],
        origin: DVec3,
        normal: DVec3,
    ) -> Vec<(DVec3, DVec3, u32, u32)> {
        let flat = |id: u32| {
            let p = self.point(id);
            p - normal * (p - origin).dot(normal)
        };
        border
            .iter()
            .filter(|edge| !edge.wall && edge.side == side)
            .map(|edge| (flat(edge.a), flat(edge.b), edge.a, edge.b))
            .collect()
    }

    /// The vertices of one side's swept surface: the triangles that leave its
    /// outline away from the face and keep to its profile (every vertex within
    /// a fraction of an outline segment of the outline, seen along the sweep).
    /// Planes that merely touch the outline (walls) leave the profile and are
    /// not part of it. It stops at vertices that touch a surface which does not
    /// run along the sweep (an end cap, another step), which it includes.
    fn swept_region(
        &self,
        side: usize,
        border: &[BorderEdge],
        outline: &[u32],
        patch: &HashSet<usize>,
        normal: DVec3,
        origin: DVec3,
    ) -> Vec<u32> {
        let segments = self.outline_segments(side, border, origin, normal);
        let flat = |p: DVec3| p - normal * (p - origin).dot(normal);
        let near_outline = |p: DVec3| {
            let p = flat(p);
            segments
                .iter()
                .map(|&(a, b, _, _)| {
                    let reach = (0.1 * a.distance(b)).max(32.0 * self.noise);
                    (closest_on_segment(p, a, b).distance(p), reach)
                })
                .any(|(gap, reach)| gap <= reach)
        };
        let seam: HashSet<u32> = outline.iter().copied().collect();
        let blocks = |id: u32| {
            !seam.contains(&id)
                && self.fans[id as usize]
                    .iter()
                    .any(|&t| !patch.contains(&t) && self.normals[t].dot(normal).abs() > SWEEP_COS)
        };
        let mut found: HashSet<usize> = HashSet::new();
        let mut queue: VecDeque<usize> = VecDeque::new();
        for edge in border.iter().filter(|edge| !edge.wall && edge.side == side) {
            if found.insert(edge.neighbor) {
                queue.push_back(edge.neighbor);
            }
        }
        while let Some(t) = queue.pop_front() {
            let tri = self.mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                // An edge along such a row leads to what lies beyond it.
                if blocks(a) && blocks(b) {
                    continue;
                }
                for &other in &self.edges[&(a.min(b), a.max(b))] {
                    if other == t
                        || found.contains(&other)
                        || patch.contains(&other)
                        || self.normals[other].dot(normal).abs() > SWEEP_COS
                    {
                        continue;
                    }
                    if self.mesh.triangles[other]
                        .iter()
                        .all(|&id| near_outline(self.point(id)))
                    {
                        found.insert(other);
                        queue.push_back(other);
                    }
                }
            }
        }
        let mut ids: Vec<u32> = found.iter().flat_map(|&t| self.mesh.triangles[t]).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Decide who conforms and where each of its outline vertices goes.
    /// `keep` is a point on the surface that stays. Without it the shorter
    /// side conforms; `strict` refuses when the two are comparable.
    pub(crate) fn plan(
        &self,
        a: &Analysis,
        keep: Option<DVec3>,
        strict: bool,
    ) -> Result<Plan, MeshEditError> {
        let (short, long) = if a.length[0] <= a.length[1] {
            (0, 1)
        } else {
            (1, 0)
        };
        let comparable = a.length[short] >= COMPARABLE * a.length[long];
        let x = match keep {
            Some(point) => {
                let offset = (point - a.origin).dot(a.normal);
                if offset.abs() <= 8.0 * self.noise {
                    return Err(MeshEditError::Ambiguous(
                        "keep lies in the step's own plane, so it does not say which side stays: pass a face or edge on one side of the step".into(),
                    ));
                }
                usize::from(offset > 0.0)
            }
            None => {
                if comparable && strict {
                    return Err(MeshEditError::Ambiguous(format!(
                        "The two surfaces beside this step run similar distances along it: {:.2} mm in front ({}) and {:.2} mm behind ({}). Closing it moves one of them onto the other, and nothing here says which should stay, so a wrong guess would reshape the wrong surface. Call remove_mesh_step with keep: a face or edge on the side that stays unchanged; the other side then conforms to it.",
                        a.length[0],
                        a.side_name(0),
                        a.length[1],
                        a.side_name(1)
                    )));
                }
                short
            }
        };
        let y = 1 - x;
        let at = |id: u32| self.point(id);
        let y_ids: HashSet<u32> = a.outline[y].iter().copied().collect();
        let x_ids: HashSet<u32> = a.outline[x].iter().copied().collect();
        let segments: Vec<(u32, u32)> = a
            .border
            .iter()
            .filter(|edge| !edge.wall && edge.side == y)
            .map(|edge| (edge.a, edge.b))
            .collect();
        let mut walls: HashMap<u32, Vec<u32>> = HashMap::new();
        for edge in a.border.iter().filter(|edge| edge.wall) {
            walls.entry(edge.a).or_default().push(edge.b);
            walls.entry(edge.b).or_default().push(edge.a);
        }
        if a.outline[x].len().saturating_mul(segments.len()) > 40_000_000 {
            return reject("the step's outlines are too long to line up".into());
        }
        let nearest = |p: DVec3| {
            segments
                .iter()
                .map(|&(s, t)| closest_on_segment(p, at(s), at(t)))
                .min_by(|l, r| p.distance(*l).total_cmp(&p.distance(*r)))
        };
        let mut targets: HashMap<u32, DVec3> = HashMap::new();
        let mut walled: HashSet<u32> = HashSet::new();
        for &v in &a.outline[x] {
            if y_ids.contains(&v) {
                continue;
            }
            // A corner that meets a wall slides along it to the other outline.
            let mut visited = HashSet::from([v]);
            let mut current = v;
            let mut reached = None;
            while let Some(next) = walls
                .get(&current)
                .and_then(|list| list.iter().copied().find(|id| !visited.contains(id)))
            {
                if y_ids.contains(&next) {
                    reached = Some(next);
                    break;
                }
                if x_ids.contains(&next) {
                    break;
                }
                visited.insert(next);
                current = next;
            }
            if let Some(id) = reached {
                targets.insert(v, at(id));
                walled.insert(v);
            } else if let Some(p) = nearest(at(v)) {
                targets.insert(v, p);
            }
        }
        // Corners of the kept outline that no vertex landed on take the
        // nearest vertex of the conforming outline, so both outlines share
        // every vertex and the seam closes without a kink.
        let mut bends: Vec<(u32, f64)> = Vec::new();
        for &b in &a.outline[y] {
            if x_ids.contains(&b) {
                continue;
            }
            let reach = segments
                .iter()
                .filter(|&&(s, t)| s == b || t == b)
                .map(|&(s, t)| at(s).distance(at(t)))
                .fold(f64::MAX, f64::min);
            if reach < f64::MAX {
                bends.push((b, 0.5 * reach));
            }
        }
        if bends.len().saturating_mul(targets.len()) <= 20_000_000 {
            let mut offers: Vec<(f64, u32, u32)> = Vec::new();
            for &(b, reach) in &bends {
                for (&v, &target) in &targets {
                    if walled.contains(&v) {
                        continue;
                    }
                    let gap = target.distance(at(b));
                    if gap <= reach {
                        offers.push((gap, b, v));
                    }
                }
            }
            offers.sort_by(|l, r| l.0.total_cmp(&r.0).then(l.1.cmp(&r.1)).then(l.2.cmp(&r.2)));
            let mut taken_bends: HashSet<u32> = HashSet::new();
            let mut taken_vertices: HashSet<u32> = HashSet::new();
            for (_, b, v) in offers {
                if taken_bends.contains(&b) || taken_vertices.contains(&v) {
                    continue;
                }
                taken_bends.insert(b);
                taken_vertices.insert(v);
                targets.insert(v, at(b));
            }
        }
        // The mismatch across the surface, from the outward normals beside
        // the conforming outline.
        let mut gap = 0.0_f64;
        let mut outside = false;
        for (&v, &target) in &targets {
            let outward: DVec3 = a
                .border
                .iter()
                .filter(|edge| !edge.wall && edge.side == x && (edge.a == v || edge.b == v))
                .map(|edge| self.normals[edge.neighbor])
                .sum();
            let across = (target - at(v)).dot(outward.normalize_or_zero());
            if across.abs() > gap {
                gap = across.abs();
                outside = across < 0.0;
            }
        }
        let mut targets: Vec<(u32, DVec3)> = targets.into_iter().collect();
        targets.sort_by_key(|&(id, _)| id);
        Ok(Plan {
            x,
            targets,
            gap,
            outside,
            comparable,
        })
    }

    /// The new position of every vertex the plan moves. An outline vertex goes
    /// to its target; every other vertex of the conforming surface takes the
    /// shift of the outline at the same place along the profile, whatever its
    /// distance from the face, so the surface stays a straight sweep.
    fn moves(&self, a: &Analysis, plan: &Plan) -> HashMap<u32, DVec3> {
        let segments = self.outline_segments(plan.x, &a.border, a.origin, a.normal);
        let shifts: HashMap<u32, DVec3> = plan
            .targets
            .iter()
            .map(|&(v, target)| (v, target - self.point(v)))
            .collect();
        let shift_of = |id: u32| shifts.get(&id).copied().unwrap_or(DVec3::ZERO);
        let mut moved: HashMap<u32, DVec3> = HashMap::new();
        let seam: HashSet<u32> = a.outline[plan.x].iter().copied().collect();
        // The face's own corners that are not on the conforming outline stay:
        // the kept outline and the wall pieces do not move.
        let fixed: HashSet<u32> = a
            .border
            .iter()
            .flat_map(|edge| [edge.a, edge.b])
            .filter(|id| !seam.contains(id))
            .collect();
        let ids = a.region[plan.x].iter().chain(&a.outline[plan.x]);
        for &u in ids {
            if fixed.contains(&u) {
                continue;
            }
            let p = self.point(u);
            let flat = p - a.normal * (p - a.origin).dot(a.normal);
            let shift = if seam.contains(&u) {
                shift_of(u)
            } else {
                let Some((_, shift)) = segments
                    .iter()
                    .map(|&(s, t, ids, idt)| {
                        let ab = t - s;
                        let at = if ab.length_squared() > 0.0 {
                            ((flat - s).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let gap = (s + ab * at).distance(flat);
                        (gap, shift_of(ids) * (1.0 - at) + shift_of(idt) * at)
                    })
                    .min_by(|l, r| l.0.total_cmp(&r.0))
                else {
                    continue;
                };
                shift
            };
            if shift.length() > 2.0 * self.noise {
                moved.insert(u, p + shift);
            }
        }
        moved
    }

    fn mismatch_text(&self, a: &Analysis, plan: &Plan) -> String {
        format!(
            "the one on {} sits up to {:.2} mm {} the one on {}",
            a.side_name(plan.x),
            plan.gap,
            if plan.outside { "outside" } else { "inside" },
            a.side_name(1 - plan.x)
        )
    }

    /// Whether the face at `point` is two surfaces that fail to line up by a
    /// small mismatch: the plan, when it is.
    fn small_step(&self, point: DVec3, normal: DVec3) -> Option<(Analysis, Plan)> {
        let analysis = self.analyze(point, normal).ok()?;
        let plan = self.plan(&analysis, None, false).ok()?;
        let shorter = analysis.length[plan.x].min(analysis.length[1 - plan.x]);
        (plan.gap > 4.0 * self.noise && plan.gap <= MISMATCH_RATIO * shorter)
            .then_some((analysis, plan))
    }

    /// The reading of a face that is a step, for inspect.
    pub(crate) fn reading(&self, point: DVec3, normal: DVec3) -> Option<String> {
        let (analysis, plan) = self.small_step(point, normal)?;
        let mut text = format!(
            "Step between two surfaces that don't line up: {}. remove_mesh_step closes it.",
            self.mismatch_text(&analysis, &plan)
        );
        if plan.comparable {
            text.push_str(
                " The two sides run similar distances, so pass keep (a face or edge on the side that stays).",
            );
        }
        Some(text)
    }

    /// The refusal for another tool handed a step face.
    pub(crate) fn notice(&self, point: DVec3, normal: DVec3, tool: &str) -> Option<MeshEditError> {
        let (analysis, plan) = self.small_step(point, normal)?;
        Some(MeshEditError::Rejected(format!(
            "The picked face is a step between two surfaces that don't line up ({}), not a flat to {tool}. remove_mesh_step closes it by moving the shorter side onto the other; pass the same face.",
            self.mismatch_text(&analysis, &plan)
        )))
    }
}

/// What a refusal says about the face a triangle belongs to: its normal,
/// where it is and how big, and the tool that handles it when one does (a
/// step between two surfaces: remove_mesh_step; otherwise, a round, chamfer or
/// ledge in the way of a face being carried to a corner: extend_mesh_face).
pub(crate) fn face_note(mesh: &Mesh, triangle: usize) -> String {
    if triangle >= mesh.triangles.len() {
        return String::new();
    }
    let ctx = Ctx::new(mesh);
    let normal = ctx.normals[triangle];
    let patch = ctx.flat_patch(triangle);
    let area: f64 = patch.iter().map(|&t| mesh.area(t)).sum();
    let (low, high) = patch
        .iter()
        .flat_map(|&t| mesh.triangles[t])
        .map(|id| ctx.point(id))
        .fold(
            (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN)),
            |(lo, hi), p| (lo.min(p), hi.max(p)),
        );
    let size = high - low;
    let mut text = format!(
        "the face with normal {} centred at {} ({} mm², spanning {} x {} x {} mm)",
        tuple(normal),
        tuple((low + high) / 2.0),
        num(area),
        num(size.x),
        num(size.y),
        num(size.z)
    );
    if normal != DVec3::ZERO && ctx.small_step(ctx.centroid(triangle), normal).is_some() {
        text.push_str(
            "; it is a step between two surfaces that don't line up, which remove_mesh_step closes",
        );
    } else {
        text.push_str(
            "; if a round, chamfer or ledge lies between the face you are moving and the corner it should reach, extend_mesh_face carries the face out to that corner instead",
        );
    }
    text
}

/// A step between two surfaces on `mesh`, if the face at `point` is one.
pub(crate) fn step_reading(mesh: &Mesh, point: DVec3, normal: DVec3) -> Option<String> {
    Ctx::new(mesh).reading(point, normal)
}

/// The refusal that points to remove_mesh_step, when the face is a step.
pub(crate) fn step_notice(
    mesh: &Mesh,
    point: [f64; 3],
    normal: [f64; 3],
    tool: &str,
) -> Option<MeshEditError> {
    Ctx::new(mesh).notice(DVec3::from_array(point), DVec3::from_array(normal), tool)
}

/// Close the step at `point` (a point on the face) with `normal`. `keep` is a
/// point on the surface that stays unchanged. Returns the edited mesh and a
/// reading of what moved.
pub(crate) fn remove_step(
    mesh: &Mesh,
    point: [f64; 3],
    normal: [f64; 3],
    keep: Option<[f64; 3]>,
) -> Result<(Mesh, String), MeshEditError> {
    ensure_closed(mesh)?;
    let ctx = Ctx::new(mesh);
    let analysis = ctx.analyze(DVec3::from_array(point), DVec3::from_array(normal))?;
    let plan = ctx.plan(&analysis, keep.map(DVec3::from_array), true)?;
    let moved = ctx.moves(&analysis, &plan);
    let deviation = plan
        .targets
        .iter()
        .map(|&(id, target)| target.distance(ctx.point(id)))
        .fold(0.0_f64, f64::max);
    if moved.is_empty() {
        return reject(format!(
            "the two outlines of the step already coincide (within {} mm), so there is nothing to move; the face of {} mm² is a sliver of the mesh itself",
            num(2.0 * ctx.noise),
            num(analysis.area)
        ));
    }
    let edited = commit_step(&ctx, &analysis, moved)?;
    // Whatever is left in the face's plane over the old outline is a step.
    let seam: HashSet<[i64; 3]> = analysis
        .border
        .iter()
        .flat_map(|edge| [edge.a, edge.b])
        .map(|id| {
            let p = plan
                .targets
                .iter()
                .find(|&&(moved, _)| moved == id)
                .map_or(ctx.point(id), |&(_, target)| target);
            key(p)
        })
        .collect();
    let residual: f64 = (0..edited.triangles.len())
        .filter(|&t| {
            let corners = edited.corners(t);
            corners.iter().all(|p| {
                (p - analysis.origin).dot(analysis.normal).abs() <= 8.0 * ctx.noise
                    && seam.contains(&key(*p))
            }) && edited
                .cross(t)
                .normalize_or_zero()
                .dot(analysis.normal)
                .abs()
                > 0.999
        })
        .map(|t| edited.area(t))
        .sum();
    if residual > 1e-6 * analysis.area.max(1e-12) {
        return reject(format!(
            "closing the step would leave {} mm² of the {} mm² face in place: the two outlines do not line up vertex for vertex",
            num(residual),
            num(analysis.area)
        ));
    }
    let reading = format!(
        "Closed the step at {}: moved the {:.2} mm side ({}) by up to {:.3} mm onto the profile of the other side ({}); the {} mm² step face is gone, and the surface sits {:.3} mm {} the other one's.",
        tuple(analysis.origin),
        analysis.length[plan.x],
        analysis.side_name(plan.x),
        deviation,
        analysis.side_name(1 - plan.x),
        num(analysis.area),
        plan.gap,
        if plan.outside { "outside" } else { "inside" },
    );
    Ok((edited, reading))
}

fn key(p: DVec3) -> [i64; 3] {
    [p.x, p.y, p.z].map(|value| (value / (WELD * 0.1)).round() as i64)
}

/// Move the vertices, drop the face, weld what landed together and stitch the
/// seam, then check the result the way every move edit does.
fn commit_step(
    ctx: &Ctx<'_>,
    a: &Analysis,
    moved: HashMap<u32, DVec3>,
) -> Result<Mesh, MeshEditError> {
    collapse_faces(ctx.mesh, &a.patch, moved, "closing the step")
}

/// Faces that a move collapses to zero area: whole coplanar faces (a riser, a
/// sliver, a seam) every triangle of which ends up with no height once the
/// `moved` vertices are at their targets. Triangles that merely shrink, and
/// faces only some of whose triangles collapse, are left to the generic
/// collapse repair.
pub(crate) fn collapsing_faces(mesh: &Mesh, moved: &HashMap<u32, DVec3>) -> HashSet<usize> {
    let position = |id: u32| {
        moved
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let height = |corners: [DVec3; 3]| {
        let [p, q, r] = corners;
        let longest = [(q - p), (r - q), (p - r)]
            .iter()
            .map(|side| side.length())
            .fold(0.0_f64, f64::max);
        if longest > 0.0 {
            (q - p).cross(r - p).length() / longest
        } else {
            0.0
        }
    };
    let fans = vertex_triangles(mesh);
    let touched: HashSet<usize> = moved
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .collect();
    let collapsing: HashSet<usize> = touched
        .iter()
        .copied()
        .filter(|&t| {
            height(mesh.corners(t)) > WELD && height(mesh.triangles[t].map(position)) <= WELD
        })
        .collect();
    let edges = edge_map(mesh);
    let mut faces: HashSet<usize> = HashSet::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for &seed in &collapsing {
        if seen.contains(&seed) {
            continue;
        }
        let normal = mesh.cross(seed).normalize_or_zero();
        let offset = mesh.corners(seed)[0].dot(normal);
        let mut component: HashSet<usize> = HashSet::from([seed]);
        let mut queue = VecDeque::from([seed]);
        while let Some(t) = queue.pop_front() {
            let tri = mesh.triangles[t];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                for &other in &edges[&(a.min(b), a.max(b))] {
                    if component.contains(&other) {
                        continue;
                    }
                    let flat = mesh.cross(other).normalize_or_zero().dot(normal) >= COPLANAR_COS
                        && mesh
                            .corners(other)
                            .iter()
                            .all(|p| (p.dot(normal) - offset).abs() <= WELD);
                    if flat {
                        component.insert(other);
                        queue.push_back(other);
                    }
                }
            }
        }
        seen.extend(component.iter().copied());
        if component.iter().all(|t| collapsing.contains(t)) {
            faces.extend(component);
        }
    }
    faces
}

/// Move the vertices, drop the `patch` faces (they end with no area), weld
/// what landed together and stitch the seam, then check the result the way
/// every move edit does. `subject` names the edit in the refusals.
pub(crate) fn collapse_faces(
    original: &Mesh,
    patch: &HashSet<usize>,
    mut moved: HashMap<u32, DVec3>,
    subject: &str,
) -> Result<Mesh, MeshEditError> {
    let (relaid, reference, refill) = retriangulate_planes(original, patch, &moved);
    moved.extend(refill.extra_targets.iter().map(|(&id, &p)| (id, p)));
    let fans = vertex_triangles(&relaid);
    let position = |id: u32| {
        moved
            .get(&id)
            .copied()
            .unwrap_or(relaid.vertices[id as usize])
    };
    let touched: HashSet<usize> = moved
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .filter(|t| !patch.contains(t))
        .collect();
    let mut flipped: Vec<usize> = Vec::new();
    for &index in &touched {
        let before = reference
            .get(&index)
            .copied()
            .unwrap_or_else(|| relaid.cross(index));
        let [p, q, r] = relaid.triangles[index].map(position);
        let after = (q - p).cross(r - p);
        let longest = [(q - p), (r - q), (p - r)]
            .iter()
            .map(|side| side.length())
            .fold(0.0_f64, f64::max);
        let height = if longest > 0.0 {
            after.length() / longest
        } else {
            0.0
        };
        let cosine = before.dot(after) / (before.length() * after.length()).max(1e-300);
        if height > WELD && cosine < -0.01 {
            flipped.push(index);
        }
    }
    if !flipped.is_empty() {
        flipped.sort_unstable();
        let first = flipped[0];
        let [p, q, r] = relaid.corners(first);
        return reject(format!(
            "{subject} would flip {} triangle{} of the neighbouring surface with normal {} near {}: the outlines cross each other there. The first is part of {}.",
            flipped.len(),
            if flipped.len() == 1 { "" } else { "s" },
            tuple(relaid.cross(first).normalize_or_zero()),
            tuple((p + q + r) / 3.0),
            face_note(&relaid, first)
        ));
    }
    let mut vertices = relaid.vertices.clone();
    for (&id, &p) in &moved {
        vertices[id as usize] = p;
    }
    let kept: Vec<[u32; 3]> = relaid
        .triangles
        .iter()
        .enumerate()
        .filter(|(index, _)| !patch.contains(index))
        .map(|(_, t)| *t)
        .collect();
    let candidates: HashSet<u32> = moved.keys().copied().collect();
    let mut edited =
        repair_collapsed(vertices, kept, &candidates, WELD).map_err(|error| match error {
            MeshEditError::Rejected(_) => error,
            other => MeshEditError::Rejected(format!(
                "{subject} would squeeze triangles that cannot be removed cleanly ({other})"
            )),
        })?;
    stitch(&mut edited)?;
    ensure_closed(&edited).map_err(|_| {
        MeshEditError::Rejected(format!(
            "{subject} would leave the mesh with open or non-manifold edges"
        ))
    })?;
    let folds = new_folds(original, &edited);
    if !folds.is_empty() {
        let count = folds.len();
        let repaired = repair_folds(&edited)
            .map(|(repaired, _)| repaired)
            .ok()
            .filter(|repaired| {
                ensure_closed(repaired).is_ok() && new_folds(original, repaired).is_empty()
            });
        let Some(repaired) = repaired else {
            return reject(format!(
                "{subject} would fold {count} pair{} of triangles over each other and they cannot be laid out again; the first fold is in {}",
                if count == 1 { "" } else { "s" },
                face_note(&edited, folds[0].0)
            ));
        };
        edited = repaired;
    }
    let landed: HashSet<[i64; 3]> = moved.values().map(|p| key(*p)).collect();
    let changed: HashSet<usize> = (0..edited.triangles.len())
        .filter(|&index| {
            edited.triangles[index]
                .iter()
                .any(|&id| landed.contains(&key(edited.vertices[id as usize])))
        })
        .collect();
    let crossing = crossings(&edited, &changed);
    if crossing > 0 {
        return reject(format!(
            "{subject} would push {crossing} triangle{} through the surface beside it",
            if crossing == 1 { "" } else { "s" }
        ));
    }
    Ok(edited)
}

/// Move the vertices and let the triangles around them follow. When that is
/// refused and the move collapses whole faces (a riser, a sliver or a seam
/// closing to zero height), those faces are removed and the seam stitched
/// instead, the way remove_mesh_step closes a step. Everything is checked as
/// by [`commit_moves`](crate::mesh_move_edge::commit_moves); the refusal is the
/// plain move's when both fail.
pub(crate) fn commit_moves_collapsing(
    mesh: &Mesh,
    moved: HashMap<u32, DVec3>,
    subject: &str,
) -> Result<Mesh, MeshEditError> {
    match crate::mesh_move_edge::commit_moves(mesh, moved.clone(), subject) {
        Ok(edited) => Ok(edited),
        Err(first) => {
            let faces = collapsing_faces(mesh, &moved);
            if faces.is_empty() {
                return Err(first);
            }
            collapse_faces(mesh, &faces, moved, subject).map_err(|_| first)
        }
    }
}

/// Directed edges used once: the open border of a mesh, with their triangles.
fn open_edges(mesh: &Mesh) -> Vec<(u32, u32, usize)> {
    let mut directed: HashSet<(u32, u32)> = HashSet::new();
    for t in &mesh.triangles {
        for k in 0..3 {
            directed.insert((t[k], t[(k + 1) % 3]));
        }
    }
    let mut open = Vec::new();
    for (index, t) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if !directed.contains(&(b, a)) {
                open.push((a, b, index));
            }
        }
    }
    open
}

/// Close the seam the face left: every open edge that has a vertex of the
/// opposite outline on it is split there, so the two outlines share every
/// vertex. A vertex that sits off the edge by a fraction of its length (a
/// corner of the other outline that no vertex took) is let into it, bending
/// the seam row by that much.
fn stitch(mesh: &mut Mesh) -> Result<(), MeshEditError> {
    let exact = 0.2 * WELD;
    for pass in 0..2 {
        for _ in 0..64 {
            let open = open_edges(mesh);
            if open.is_empty() {
                return Ok(());
            }
            let ends: Vec<u32> = {
                let mut ids: Vec<u32> = open.iter().flat_map(|&(a, b, _)| [a, b]).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            };
            if open.len().saturating_mul(ends.len()) > 40_000_000 {
                return reject("the seam of the closed step is too long to stitch".into());
            }
            let mut touched: HashSet<usize> = HashSet::new();
            let mut changed = false;
            for &(p, q, t) in &open {
                if touched.contains(&t) {
                    continue;
                }
                let (pp, pq) = (mesh.vertices[p as usize], mesh.vertices[q as usize]);
                let along = pq - pp;
                let length2 = along.length_squared();
                if length2 <= 0.0 {
                    continue;
                }
                let mut hits: Vec<(f64, u32)> = Vec::new();
                for &r in &ends {
                    if r == p || r == q {
                        continue;
                    }
                    let pr = mesh.vertices[r as usize];
                    let s = (pr - pp).dot(along) / length2;
                    if !(1e-9..1.0 - 1e-9).contains(&s) {
                        continue;
                    }
                    let off = (pr - (pp + along * s)).length();
                    let limit = if pass == 0 {
                        exact
                    } else {
                        0.25 * length2.sqrt()
                    };
                    if off <= limit {
                        hits.push((s, r));
                    }
                }
                if hits.is_empty() {
                    continue;
                }
                hits.sort_by(|l, r| l.0.total_cmp(&r.0));
                let tri = mesh.triangles[t];
                let Some(k) = (0..3).find(|&k| tri[k] == p && tri[(k + 1) % 3] == q) else {
                    continue;
                };
                let c = tri[(k + 2) % 3];
                let before = mesh.cross(t);
                let mut chain = vec![p];
                chain.extend(hits.iter().map(|&(_, r)| r));
                chain.push(q);
                let pieces: Vec<[u32; 3]> = chain.windows(2).map(|w| [w[0], w[1], c]).collect();
                let pc = mesh.vertices[c as usize];
                let reversed = pieces.iter().any(|piece| {
                    let [x, y, z] = piece.map(|id| mesh.vertices[id as usize]);
                    (y - x).cross(z - x).dot(before) < 0.0
                        || (pass == 1 && (pc - pp).cross(pq - pp).length() <= 0.0)
                });
                if reversed {
                    continue;
                }
                mesh.triangles[t] = pieces[0];
                mesh.triangles.extend_from_slice(&pieces[1..]);
                touched.insert(t);
                changed = true;
            }
            if !changed {
                break;
            }
        }
    }
    let open = open_edges(mesh);
    if open.is_empty() {
        return Ok(());
    }
    let first = mesh.vertices[open[0].0 as usize];
    reject(format!(
        "closing the step would leave {} open edge{} near {}: the two outlines do not line up vertex for vertex",
        open.len(),
        if open.len() == 1 { "" } else { "s" },
        tuple(first)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real mesh whose step face lies between a 1 mm lip and the body
    /// behind it, kept as `fixtures/mesh/lip_step.stl`.
    fn lip_step_fixture() -> std::path::PathBuf {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/mesh/lip_step.stl");
        assert!(
            path.is_file(),
            "missing mesh fixture {}; copy the STL into fixtures/mesh/ so this test can run",
            path.display()
        );
        path
    }

    /// The real mesh's step face between a 1 mm lip and the body behind it.
    #[test]
    #[ignore = "needs fixtures/mesh/lip_step.stl, which is not in the repository"]
    fn the_real_lip_step_closes_to_zero_area() {
        let bytes = std::fs::read(lip_step_fixture()).expect("read the lip step fixture");
        let mesh = Mesh::from_binary_stl(&bytes).unwrap();
        let point = [0.1, 5.0, 32.55];
        let normal = [0.0, -1.0, 0.0];
        let (edited, reading) = remove_step(&mesh, point, normal, None).unwrap();
        assert!(reading.contains("Closed the step"), "{reading}");
        ensure_closed(&edited).unwrap();
        let ctx = Ctx::new(&edited);
        // Nothing lies in the seam plane over the old face any more.
        let left: f64 = (0..edited.triangles.len())
            .filter(|&t| {
                let [a, b, c] = edited.corners(t);
                let centre = (a + b + c) / 3.0;
                [a, b, c].iter().all(|p| (p.y - 5.0).abs() < 1e-6)
                    && (-0.01..0.52).contains(&centre.x)
                    && (32.1..33.01).contains(&centre.z)
            })
            .map(|t| edited.area(t))
            .sum();
        assert!(left < 1e-9, "{left} mm² left at the seam");
        assert!(ctx.mesh.triangles.len() < mesh.triangles.len());
    }
}
