//! Move one mesh edge onto a target (another edge's line, a plane, a point or
//! an offset). The vertices on the edge's chain move; the triangles around them
//! stretch and tilt to follow. A move that would flip, fold or cross triangles,
//! or leave the mesh open, is rejected with the measured reason.

use crate::mates::types::Mesh;
use crate::mesh_edit::{EdgeTarget, MeshEditError};
use crate::mesh_surface::{
    WELD, edge_map, ensure_closed, new_folds, repair_collapsed, repair_folds,
    retriangulate_planes, vertex_triangles,
};
use glam::DVec3;
use std::collections::{HashMap, HashSet, VecDeque};

/// Two facet normals this close (cosine, in either facing) lie in one plane:
/// the same crease test the edge overlay uses.
const CREASE_COS: f64 = 0.906307787;

fn reject<T>(message: String) -> Result<T, MeshEditError> {
    Err(MeshEditError::Rejected(message))
}

fn number(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0 + 0.0;
    format!("{rounded}")
}

fn tuple(vector: DVec3) -> String {
    format!(
        "({}, {}, {})",
        number(vector.x),
        number(vector.y),
        number(vector.z)
    )
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

/// How every vertex of the edge is displaced.
struct Plan<'a> {
    start: DVec3,
    unit: DVec3,
    length: f64,
    target: &'a EdgeTarget,
    direction: Option<DVec3>,
}

impl<'a> Plan<'a> {
    fn new(
        start: [f64; 3],
        end: [f64; 3],
        target: &'a EdgeTarget,
        direction: Option<[f64; 3]>,
    ) -> Result<Self, MeshEditError> {
        let (start, end) = (DVec3::from_array(start), DVec3::from_array(end));
        let length = start.distance(end);
        if !start.is_finite() || !end.is_finite() || length <= WELD {
            return reject("the picked edge has no length".into());
        }
        let direction = match direction {
            None => None,
            Some(direction) => {
                let direction = DVec3::from_array(direction);
                if !direction.is_finite() || direction.length_squared() < 1e-18 {
                    return reject("direction must be a non-zero vector".into());
                }
                Some(direction.normalize())
            }
        };
        match target {
            EdgeTarget::Edge { start, end } => {
                if !finite(&[start[0], start[1], start[2], end[0], end[1], end[2]])
                    || DVec3::from_array(*start).distance(DVec3::from_array(*end)) <= WELD
                {
                    return reject("the target edge has no length".into());
                }
            }
            EdgeTarget::Plane { point, normal } => {
                if !finite(&[point[0], point[1], point[2], normal[0], normal[1], normal[2]])
                    || DVec3::from_array(*normal).length_squared() < 1e-18
                {
                    return reject("the target plane needs a point and a normal".into());
                }
            }
            EdgeTarget::Point { point } => {
                if !finite(point) {
                    return reject("the target point must be finite".into());
                }
            }
            EdgeTarget::Offset { offset_mm } => {
                if !finite(offset_mm) {
                    return reject("offset_mm must be finite".into());
                }
                if direction.is_some() {
                    return reject(
                        "offset_mm already gives the direction; leave direction out".into(),
                    );
                }
            }
        }
        Ok(Self {
            start,
            unit: (end - start) / length,
            length,
            target,
            direction,
        })
    }

    /// Distance within which a constrained move counts as reaching its target.
    fn reach(&self) -> f64 {
        WELD.max(1e-5 * self.length)
    }

    /// The displacement of the point `p` on the edge.
    fn displacement(&self, p: DVec3) -> Result<DVec3, MeshEditError> {
        let miss = |what: &str, gap: f64| {
            reject(format!(
                "moving the edge along {} cannot reach {what}: it stays {} mm away",
                tuple(self.direction.unwrap_or(DVec3::ZERO)),
                number(gap)
            ))
        };
        match self.target {
            EdgeTarget::Offset { offset_mm } => Ok(DVec3::from_array(*offset_mm)),
            EdgeTarget::Point { point } => {
                let point = DVec3::from_array(*point);
                // The edge's line is brought through the point.
                let from = point - self.start;
                let across = from - self.unit * from.dot(self.unit);
                let Some(direction) = self.direction else {
                    return Ok(across);
                };
                let slant = direction - self.unit * direction.dot(self.unit);
                if slant.length_squared() < 1e-18 {
                    return reject(
                        "the direction runs along the edge, so it cannot bring the edge to the point"
                            .into(),
                    );
                }
                let travel = across.dot(slant) / slant.dot(slant);
                let gap = (across - slant * travel).length();
                if gap > self.reach() {
                    return miss("the point", gap);
                }
                Ok(direction * travel)
            }
            EdgeTarget::Edge { start, end } => {
                let start = DVec3::from_array(*start);
                let unit = (DVec3::from_array(*end) - start).normalize();
                let across = (p - start) - unit * (p - start).dot(unit);
                let Some(direction) = self.direction else {
                    return Ok(-across);
                };
                let slant = direction - unit * direction.dot(unit);
                if slant.length_squared() < 1e-18 {
                    return reject(
                        "the direction runs along the target edge, so it cannot bring the edge onto it"
                            .into(),
                    );
                }
                let travel = -across.dot(slant) / slant.dot(slant);
                let gap = (across + slant * travel).length();
                if gap > self.reach() {
                    return miss("the target edge", gap);
                }
                Ok(direction * travel)
            }
            EdgeTarget::Plane { point, normal } => {
                let normal = DVec3::from_array(*normal).normalize();
                let height = (p - DVec3::from_array(*point)).dot(normal);
                let Some(direction) = self.direction else {
                    return Ok(-normal * height);
                };
                let rate = direction.dot(normal);
                if rate.abs() < 1e-6 {
                    return reject(
                        "the direction runs along the target plane, so it never reaches it".into(),
                    );
                }
                Ok(direction * (-height / rate))
            }
        }
    }

    fn target_name(&self) -> &'static str {
        match self.target {
            EdgeTarget::Edge { .. } => "the target edge",
            EdgeTarget::Plane { .. } => "the target face's plane",
            EdgeTarget::Point { .. } => "the target point",
            EdgeTarget::Offset { .. } => "the requested offset",
        }
    }
}

/// Check what does not depend on the mesh.
pub(crate) fn validate(
    start: [f64; 3],
    end: [f64; 3],
    target: &EdgeTarget,
    direction: Option<[f64; 3]>,
) -> Result<(), MeshEditError> {
    let plan = Plan::new(start, end, target, direction)?;
    plan.displacement(plan.start)?;
    Ok(())
}

/// A plain-words reading of where the edge goes, from the edit alone.
pub(crate) fn describe(
    start: [f64; 3],
    end: [f64; 3],
    target: &EdgeTarget,
    direction: Option<[f64; 3]>,
) -> Option<String> {
    let plan = Plan::new(start, end, target, direction).ok()?;
    let ends = [plan.start, plan.start + plan.unit * plan.length]
        .map(|p| plan.displacement(p))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let [a, b] = [ends[0], ends[1]];
    let name = plan.target_name();
    let preposition = if matches!(target, EdgeTarget::Offset { .. }) {
        "by"
    } else {
        "onto"
    };
    if (a - b).length() <= plan.reach() {
        let distance = a.length();
        let along = if distance > 0.0 {
            a / distance
        } else {
            DVec3::ZERO
        };
        Some(format!(
            "Moved the edge {} mm along {} {preposition} {name}.",
            format!("{distance:.3}"),
            tuple(along)
        ))
    } else {
        Some(format!(
            "Moved the edge's ends {:.3} mm and {:.3} mm {preposition} {name}; each vertex was projected on it, so the edge turned.",
            a.length(),
            b.length()
        ))
    }
}

/// Vertices on the edge: those on the picked segment, then along the collinear
/// run of crease or open edges that continues it, and any weld duplicates
/// sitting on that run.
fn chain(mesh: &Mesh, plan: &Plan<'_>) -> Result<Vec<u32>, MeshEditError> {
    let along = |p: DVec3| (p - plan.start).dot(plan.unit);
    let on_line = |p: DVec3| {
        let from = p - plan.start;
        (from - plan.unit * from.dot(plan.unit)).length() <= WELD
    };
    let mut seeds: Vec<u32> = (0..mesh.vertices.len() as u32)
        .filter(|&id| {
            let p = mesh.vertices[id as usize];
            on_line(p) && (-WELD..=plan.length + WELD).contains(&along(p))
        })
        .collect();
    let ends_near = |at: f64| {
        seeds
            .iter()
            .any(|&id| (along(mesh.vertices[id as usize]) - at).abs() <= WELD)
    };
    if seeds.len() < 2 || !ends_near(0.0) || !ends_near(plan.length) {
        return reject(
            "the picked edge does not match an edge of the current mesh; pick it again".into(),
        );
    }
    let normals: Vec<DVec3> = (0..mesh.triangles.len())
        .map(|index| mesh.cross(index).normalize_or_zero())
        .collect();
    let mut sharp: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&(a, b), users) in &edge_map(mesh) {
        let crease = users.len() != 2
            || normals[users[0]].dot(normals[users[1]]).abs() < CREASE_COS
            || normals[users[0]] == DVec3::ZERO
            || normals[users[1]] == DVec3::ZERO;
        if crease {
            sharp.entry(a).or_default().push(b);
            sharp.entry(b).or_default().push(a);
        }
    }
    let mut found: HashSet<u32> = seeds.iter().copied().collect();
    let mut queue: VecDeque<u32> = seeds.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        for &next in sharp.get(&id).into_iter().flatten() {
            if !found.contains(&next) && on_line(mesh.vertices[next as usize]) {
                found.insert(next);
                queue.push_back(next);
            }
        }
    }
    let (low, high) = found
        .iter()
        .map(|&id| along(mesh.vertices[id as usize]))
        .fold((f64::MAX, f64::MIN), |(low, high), s| {
            (low.min(s), high.max(s))
        });
    seeds = (0..mesh.vertices.len() as u32)
        .filter(|&id| {
            let p = mesh.vertices[id as usize];
            found.contains(&id)
                || (on_line(p) && (low - WELD..=high + WELD).contains(&along(p)))
        })
        .collect();
    // A vertex no triangle uses is not part of the surface.
    let used: HashSet<u32> = mesh.triangles.iter().flatten().copied().collect();
    seeds.retain(|id| used.contains(id));
    Ok(seeds)
}

fn bounds(points: &[DVec3]) -> (DVec3, DVec3) {
    points.iter().fold(
        (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN)),
        |(low, high), p| (low.min(*p), high.max(*p)),
    )
}

/// True when the segment `p`..`q` passes through the inside of the triangle.
/// Grazing contact along the triangle's border is not a crossing.
fn crosses(p: DVec3, q: DVec3, [a, b, c]: [DVec3; 3], margin: f64) -> bool {
    let d = q - p;
    let (e1, e2) = (b - a, c - a);
    let h = d.cross(e2);
    let det = e1.dot(h);
    let scale = (e1.length() * e2.length() * d.length()).max(1e-300);
    if det.abs() < 1e-9 * scale {
        return false;
    }
    let f = 1.0 / det;
    let s = p - a;
    let u = f * s.dot(h);
    let qv = s.cross(e1);
    let v = f * d.dot(qv);
    let t = f * e2.dot(qv);
    u > margin && v > margin && u + v < 1.0 - margin && t > margin && t < 1.0 - margin
}

/// Pairs of changed and unchanged triangles that cross each other.
pub(crate) fn crossings(mesh: &Mesh, changed: &HashSet<usize>) -> usize {
    let corners: Vec<[DVec3; 3]> = (0..mesh.triangles.len()).map(|i| mesh.corners(i)).collect();
    let boxes: Vec<(DVec3, DVec3)> = corners.iter().map(|c| bounds(c)).collect();
    let (low, high) = changed.iter().fold(
        (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN)),
        |(low, high), &i| (low.min(boxes[i].0), high.max(boxes[i].1)),
    );
    let near: Vec<usize> = (0..corners.len())
        .filter(|&i| {
            boxes[i].0.cmple(high + WELD).all() && boxes[i].1.cmpge(low - WELD).all()
        })
        .collect();
    let mut count = 0;
    for &i in changed {
        for &j in &near {
            if i == j || (changed.contains(&j) && j < i) {
                continue;
            }
            if !(boxes[i].0.cmple(boxes[j].1 + WELD).all()
                && boxes[i].1.cmpge(boxes[j].0 - WELD).all())
            {
                continue;
            }
            let shares = mesh.triangles[i]
                .iter()
                .any(|id| mesh.triangles[j].contains(id))
                || corners[i]
                    .iter()
                    .any(|p| corners[j].iter().any(|q| p.distance(*q) <= WELD));
            if shares {
                continue;
            }
            let hit = |a: [DVec3; 3], b: [DVec3; 3]| {
                (0..3).any(|k| crosses(a[k], a[(k + 1) % 3], b, 1e-5))
            };
            if hit(corners[i], corners[j]) || hit(corners[j], corners[i]) {
                count += 1;
            }
        }
    }
    count
}

pub(crate) fn move_edge(
    mesh: &Mesh,
    start: [f64; 3],
    end: [f64; 3],
    target: &EdgeTarget,
    direction: Option<[f64; 3]>,
) -> Result<Mesh, MeshEditError> {
    ensure_closed(mesh)?;
    let plan = Plan::new(start, end, target, direction)?;
    let ids = chain(mesh, &plan)?;
    let mut moved: HashMap<u32, DVec3> = HashMap::new();
    let mut farthest = 0.0_f64;
    for &id in &ids {
        let p = mesh.vertices[id as usize];
        let shift = plan.displacement(p)?;
        farthest = farthest.max(shift.length());
        moved.insert(id, p + shift);
    }
    if farthest <= WELD {
        return reject(format!(
            "the edge already lies on {} (within {} mm)",
            plan.target_name(),
            number(WELD)
        ));
    }
    commit_moves(mesh, moved, &format!("moving the edge {farthest:.3} mm"))
}

/// Move the `moved` vertices to their new positions and let the triangles
/// around them follow. `subject` names the move in the refusals ("moving the
/// edge 0.2 mm"). A move that would flip, fold or cross triangles, or leave
/// the mesh open, is rejected with the measured reason.
pub(crate) fn commit_moves(
    mesh: &Mesh,
    mut moved: HashMap<u32, DVec3>,
    subject: &str,
) -> Result<Mesh, MeshEditError> {
    // A flat face whose outline slides inside its own plane (an end cap fanned
    // from a corner that moves) is laid out again over the moved outline; every
    // other triangle that touches the chain follows, collapses, or flips.
    let (relaid, reference, refill) = retriangulate_planes(mesh, &HashSet::new(), &moved);
    moved.extend(refill.extra_targets.iter().map(|(&id, &p)| (id, p)));
    let original = mesh;
    let mesh = &relaid;
    let fans = vertex_triangles(mesh);
    let touched: HashSet<usize> = moved
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .collect();
    let position = |id: u32| {
        moved
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let mut flipped: Vec<usize> = Vec::new();
    for &index in &touched {
        // A laid-out slot is judged by its plane's normal, not by its old corners.
        let before = reference
            .get(&index)
            .copied()
            .unwrap_or_else(|| mesh.cross(index));
        let [a, b, c] = mesh.triangles[index].map(position);
        let after = (b - a).cross(c - a);
        let longest = [(b - a), (c - b), (a - c)]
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
        let normal = mesh.cross(first).normalize_or_zero();
        let [a, b, c] = mesh.corners(first);
        return reject(format!(
            "{subject} would flip {} triangle{} of the neighbouring face with normal {} near {}; the first is part of {}",
            flipped.len(),
            if flipped.len() == 1 { "" } else { "s" },
            tuple(normal),
            tuple((a + b + c) / 3.0),
            crate::mesh_step::face_note(mesh, first)
        ));
    }

    let mut vertices = mesh.vertices.clone();
    for (&id, &p) in &moved {
        vertices[id as usize] = p;
    }
    let candidates: HashSet<u32> = moved.keys().copied().collect();
    let edited = repair_collapsed(vertices, mesh.triangles.clone(), &candidates, WELD)
        .map_err(|error| match error {
            MeshEditError::Rejected(_) => error,
            other => MeshEditError::Rejected(format!(
                "{subject} would squeeze triangles that cannot be removed cleanly ({other})"
            )),
        })?;
    ensure_closed(&edited).map_err(|_| {
        MeshEditError::Rejected(format!(
            "{subject} would leave the mesh with open or non-manifold edges"
        ))
    })?;
    // Layers the move laid exactly over each other (a ledge squeezed onto the
    // riser beside it) cancel; a fold that cannot be laid out again refuses.
    let mut edited = edited;
    let folds = new_folds(original, &edited);
    if !folds.is_empty() {
        let count = folds.len();
        let plural = if count == 1 { "" } else { "s" };
        let repaired = repair_folds(&edited)
            .map(|(repaired, _)| repaired)
            .ok()
            .filter(|repaired| {
                ensure_closed(repaired).is_ok() && new_folds(original, repaired).is_empty()
            });
        let Some(repaired) = repaired else {
            return reject(format!(
                "{subject} would fold {count} pair{plural} of triangles over each other and they cannot be laid out again; the first fold is in {}",
                crate::mesh_step::face_note(&edited, folds[0].0)
            ));
        };
        edited = repaired;
    }
    // Triangles that carry a moved position, plus anything new, must not
    // cross the rest of the surface.
    let key = |p: DVec3| {
        [p.x, p.y, p.z].map(|value| (value / (WELD * 0.1)).round() as i64)
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile in (x, z) extruded along y, as a welded mesh.
    fn extrusion(profile: &[[f64; 2]], depth: f64) -> Mesh {
        let n = profile.len();
        let at = |i: usize, y: f64| {
            [
                profile[i % n][0] as f32,
                y as f32,
                profile[i % n][1] as f32,
            ]
        };
        let mut soup = Vec::new();
        for i in 0..n {
            let (a, b, c, d) = (at(i, 0.0), at(i + 1, 0.0), at(i + 1, depth), at(i, depth));
            soup.push([a, b, c]);
            soup.push([a, c, d]);
        }
        for i in 1..n - 1 {
            soup.push([at(0, 0.0), at(i + 1, 0.0), at(i, 0.0)]);
            soup.push([at(0, depth), at(i, depth), at(i + 1, depth)]);
        }
        let mut mesh = Mesh::from_soup(&soup);
        let volume: f64 = (0..mesh.triangles.len())
            .map(|i| {
                let [a, b, c] = mesh.corners(i);
                a.dot(b.cross(c))
            })
            .sum();
        if volume < 0.0 {
            for triangle in &mut mesh.triangles {
                triangle.swap(1, 2);
            }
        }
        mesh
    }

    fn edge(x: f64, z: f64, depth: f64) -> ([f64; 3], [f64; 3]) {
        ([x, 0.0, z], [x, depth, z])
    }

    const LEDGE: [[f64; 2]; 8] = [
        [0.0, 0.0],
        [24.0, 0.0],
        [24.0, 1.0],
        [13.0, 1.0],
        [7.3, 8.27],
        [7.0, 8.27],
        [7.0, 8.5],
        [0.0, 8.5],
    ];

    #[test]
    fn a_ledge_edge_lifted_onto_the_wall_top_squeezes_the_riser_out() {
        let mesh = extrusion(&LEDGE, 10.0);
        let (start, end) = edge(7.0, 8.27, 10.0);
        let (to_start, to_end) = edge(7.0, 8.5, 10.0);
        let target = EdgeTarget::Edge {
            start: to_start,
            end: to_end,
        };
        let edited = move_edge(&mesh, start, end, &target, None).unwrap();
        assert!(edited.triangles.len() < mesh.triangles.len());
        ensure_closed(&edited).unwrap();
        assert!(
            edited
                .vertices
                .iter()
                .all(|p| !((p.z - 8.27).abs() < 1e-6 && (p.x - 7.0).abs() < 1e-6))
        );
        // Nothing but the squeezed corner moved.
        assert!(edited.vertices.iter().any(|p| (p.z - 8.27).abs() < 1e-6 && (p.x - 7.3).abs() < 1e-6));
    }
}
