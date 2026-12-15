//! Level the far end of a picked face with a reference, adding or removing
//! material: the end moves up or down onto the reference's level.
//!
//! The picked face keeps its lower end. Its far end (the boundary toward the
//! level, the smooth faces that continue it, and a small flat ledge sitting at
//! that height) moves; the face itself stretches and tilts to follow. Faces
//! beside the end keep their planes: an end vertex slides along them, on the
//! line where two of them meet when it touches two. A vertex that no such
//! slide can bring to the level refuses the edit with the measured reason.

use crate::mates::types::Mesh;
use crate::mesh_edit::{LevelTarget, MeshEditError};
use crate::mesh_step::commit_moves_collapsing;
use crate::mesh_surface::{WELD, edge_map, ensure_closed, vertex_triangles};
use glam::DVec3;
use std::collections::{HashMap, HashSet, VecDeque};

/// Two facet normals this close (cosine) lie in one plane.
const COPLANAR_COS: f64 = 0.99999;
/// Facets whose normals are this close (cosine, same facing) continue one
/// smooth surface: the crease test the edge overlay uses.
const SMOOTH_COS: f64 = 0.906307787;
/// A facet whose normal is this close to the direction of the move is flat to it.
const PARALLEL_COS: f64 = 0.9995;
/// How far a facet may sit off its face's plane and still belong to it.
const PLANE_TOL: f64 = 1e-3;
/// A slide that gains less than this toward the level per unit of travel is
/// blocked: it would take a long way for a short rise.
const MIN_SLIDE: f64 = 0.2;
const MAX_CAP_TRIANGLES: usize = 20_000;
/// The nearest candidate must be this many times nearer than the next to be
/// taken without asking.
const CLEAR_WINNER: f64 = 4.0;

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

/// `Some((axis name, sign))` when `direction` is a model axis.
fn axis_of(direction: DVec3) -> Option<(char, f64)> {
    ['x', 'y', 'z']
        .into_iter()
        .enumerate()
        .find(|&(index, _)| (direction[index].abs() - 1.0).abs() < 1e-6)
        .map(|(index, name)| (name, direction[index].signum()))
}

/// Where the level plane `direction . p = level` sits, in model terms.
fn where_is(direction: DVec3, level: f64) -> String {
    match axis_of(direction) {
        Some((name, sign)) => format!("{name} = {} mm", round3(sign * level)),
        None => format!(
            "{} mm from the origin along {}",
            round3(level),
            tuple(direction)
        ),
    }
}

/// The end of a reference that lies toward `direction`.
fn end_name(direction: DVec3) -> String {
    match axis_of(direction) {
        Some(('z', sign)) => (if sign > 0.0 { "top end" } else { "bottom end" }).into(),
        Some((name, sign)) => format!(
            "{}{} end",
            if sign > 0.0 { '+' } else { '-' },
            name.to_ascii_uppercase()
        ),
        None => format!("end toward {}", tuple(direction)),
    }
}

struct Ctx<'a> {
    mesh: &'a Mesh,
    normals: Vec<DVec3>,
    fans: Vec<Vec<usize>>,
    edges: HashMap<(u32, u32), Vec<usize>>,
}

impl<'a> Ctx<'a> {
    fn new(mesh: &'a Mesh) -> Self {
        Self {
            mesh,
            normals: (0..mesh.triangles.len())
                .map(|index| mesh.cross(index).normalize_or_zero())
                .collect(),
            fans: vertex_triangles(mesh),
            edges: edge_map(mesh),
        }
    }

    fn centroid(&self, triangle: usize) -> DVec3 {
        let [a, b, c] = self.mesh.corners(triangle);
        (a + b + c) / 3.0
    }

    fn point(&self, id: u32) -> DVec3 {
        self.mesh.vertices[id as usize]
    }

    fn across(&self, triangle: usize) -> Vec<usize> {
        let ids = self.mesh.triangles[triangle];
        let mut found = Vec::new();
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let key = (ids[a].min(ids[b]), ids[a].max(ids[b]));
            found.extend(
                self.edges[&key]
                    .iter()
                    .copied()
                    .filter(|&other| other != triangle),
            );
        }
        found
    }

    /// The triangle of the face through `point` with this `normal`.
    fn seed(&self, point: DVec3, normal: DVec3) -> Option<usize> {
        (0..self.mesh.triangles.len())
            .filter(|&index| {
                self.normals[index].dot(normal) >= 0.999
                    && (self.centroid(index) - point).dot(normal).abs() <= 1e-2
            })
            .min_by(|&l, &r| {
                (self.centroid(l) - point)
                    .length()
                    .total_cmp(&(self.centroid(r) - point).length())
            })
    }

    /// Triangles connected to `seed` in one plane: a picked face.
    fn flat_patch(&self, seed: usize) -> HashSet<usize> {
        let normal = self.normals[seed];
        let origin = self.centroid(seed);
        let mut patch = HashSet::from([seed]);
        let mut queue = VecDeque::from([seed]);
        while let Some(triangle) = queue.pop_front() {
            for other in self.across(triangle) {
                if !patch.contains(&other)
                    && self.normals[other].dot(normal) >= COPLANAR_COS
                    && (self.centroid(other) - origin).dot(normal).abs() <= PLANE_TOL
                {
                    patch.insert(other);
                    queue.push_back(other);
                }
            }
        }
        patch
    }

    fn vertices_of(&self, triangles: &HashSet<usize>) -> HashSet<u32> {
        triangles
            .iter()
            .flat_map(|&triangle| self.mesh.triangles[triangle])
            .collect()
    }
}

/// The face's far end along one direction: the face, the smooth faces that
/// continue it beyond its end, and where that ends.
struct Chain {
    face: HashSet<usize>,
    cap: HashSet<usize>,
    /// Highest level of the face's own vertices.
    face_end: f64,
    /// Highest level of the face and its continuation.
    end: f64,
    /// Distance within which two levels count as one.
    tolerance: f64,
}

fn end_chain(
    ctx: &Ctx<'_>,
    face: &HashSet<usize>,
    face_normal: DVec3,
    direction: DVec3,
    target: f64,
    exclude: &HashSet<usize>,
) -> Chain {
    let level = |id: u32| direction.dot(ctx.point(id));
    let verts = ctx.vertices_of(face);
    let face_end = verts.iter().map(|&id| level(id)).fold(f64::MIN, f64::max);
    let face_low = verts.iter().map(|&id| level(id)).fold(f64::MAX, f64::min);
    let tolerance = WELD.max(1e-3 * (face_end - face_low));
    let mut cap: HashSet<usize> = HashSet::new();
    // A face flat to the direction has no end to continue: it is its own end.
    if face_normal.dot(direction).abs() < PARALLEL_COS {
        // The continuation is looked for within one more face-extent beyond
        // the level (or the face's end), so the search scales with the
        // feature itself and not with any fixed distance.
        let ceiling = target.max(face_end) + (face_end - face_low);
        let mut queue: VecDeque<usize> = face.iter().copied().collect();
        while let Some(triangle) = queue.pop_front() {
            for other in ctx.across(triangle) {
                if face.contains(&other) || cap.contains(&other) || exclude.contains(&other) {
                    continue;
                }
                let levels = ctx.mesh.triangles[other].map(level);
                let low = levels.iter().copied().fold(f64::MAX, f64::min);
                let high = levels.iter().copied().fold(f64::MIN, f64::max);
                if ctx.normals[other].dot(ctx.normals[triangle]) >= SMOOTH_COS
                    && low >= face_end - tolerance
                    && high <= ceiling
                    && cap.len() < MAX_CAP_TRIANGLES
                {
                    cap.insert(other);
                    queue.push_back(other);
                }
            }
        }
    }
    let end = verts
        .iter()
        .copied()
        .chain(ctx.vertices_of(&cap))
        .map(level)
        .fold(f64::MIN, f64::max);
    Chain {
        face: face.clone(),
        cap,
        face_end,
        end,
        tolerance,
    }
}

struct Candidate {
    direction: DVec3,
    level: f64,
    what: String,
    chain: Chain,
    gap: f64,
}

impl Candidate {
    fn level_already(&self) -> bool {
        self.gap.abs() <= self.chain.tolerance
    }

    /// Distance never rules a level out; whether the move is valid is decided
    /// by the structure checks on the moved result.
    fn usable(&self) -> bool {
        !self.level_already()
    }

    fn summary(&self) -> String {
        let state = if self.level_already() {
            "already level".to_string()
        } else {
            format!(
                "{:.3} mm {} along {}",
                self.gap.abs(),
                if self.gap > 0.0 { "short" } else { "past" },
                tuple(self.direction)
            )
        };
        format!(
            "{} ({}; {state})",
            self.what,
            where_is(self.direction, self.level)
        )
    }
}

/// The distinct plane normals of `triangles`, each as first met.
fn plane_normals(ctx: &Ctx<'_>, triangles: impl Iterator<Item = usize>) -> Vec<DVec3> {
    let mut found: Vec<DVec3> = Vec::new();
    for triangle in triangles {
        let normal = ctx.normals[triangle];
        if normal != DVec3::ZERO && !found.iter().any(|seen| seen.dot(normal).abs() >= 0.9999) {
            found.push(normal);
        }
    }
    found
}

/// How far, and which way, the picked face's end must go to meet the reference.
pub(crate) fn level_end(
    mesh: &Mesh,
    face_point: [f64; 3],
    face_normal: [f64; 3],
    target: &LevelTarget,
) -> Result<(Mesh, String), MeshEditError> {
    ensure_closed(mesh)?;
    let ctx = Ctx::new(mesh);
    let face_point = DVec3::from_array(face_point);
    let face_normal = DVec3::from_array(face_normal).normalize();
    let Some(seed) = ctx.seed(face_point, face_normal) else {
        return reject(format!(
            "no facet of the current mesh lies on the picked face near {}; pick the face again",
            tuple(face_point)
        ));
    };
    let face = ctx.flat_patch(seed);
    let face_verts = ctx.vertices_of(&face);
    let face_center =
        face_verts.iter().map(|&id| ctx.point(id)).sum::<DVec3>() / face_verts.len() as f64;
    let face_area: f64 = face.iter().map(|&t| mesh.area(t)).sum();

    let mut exclude: HashSet<usize> = HashSet::new();
    let mut own: Vec<Candidate> = Vec::new();
    let mut others: Vec<Candidate> = Vec::new();
    let context;
    let build = |direction: DVec3, level: f64, exclude: &HashSet<usize>| {
        let chain = end_chain(&ctx, &face, face_normal, direction, level, exclude);
        let gap = level - chain.end;
        (chain, gap)
    };
    match target {
        LevelTarget::Face { point, normal } => {
            let point = DVec3::from_array(*point);
            let normal = DVec3::from_array(*normal).normalize();
            let Some(reference_seed) = ctx.seed(point, normal) else {
                return reject(format!(
                    "no facet of the current mesh lies on the reference face near {}; pick it again",
                    tuple(point)
                ));
            };
            let reference = ctx.flat_patch(reference_seed);
            if reference.contains(&seed) {
                return reject(
                    "the reference is the picked face itself; pick the face it should be level with"
                        .into(),
                );
            }
            exclude = reference.clone();
            let tilt = face_normal.dot(normal).abs().min(1.0).acos().to_degrees();
            context =
                format!("the picked face is tilted {tilt:.1} degrees from the reference face");
            // The reference's own plane, taken from the picked face's side.
            let side = normal.dot(point - face_center);
            let direction = if side >= 0.0 { normal } else { -normal };
            let level = direction.dot(point);
            let (chain, gap) = build(direction, level, &exclude);
            own.push(Candidate {
                direction,
                level,
                what: "the plane of the reference face".into(),
                chain,
                gap,
            });
            // The reference's own ends: the in-plane directions its long
            // boundary runs along, each with the reference's extreme that way.
            let reference_verts = ctx.vertices_of(&reference);
            let mut runs: Vec<(DVec3, f64)> = Vec::new();
            let mut perimeter = 0.0;
            for &triangle in &reference {
                let ids = mesh.triangles[triangle];
                for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                    let key = (ids[a].min(ids[b]), ids[a].max(ids[b]));
                    if ctx.edges[&key]
                        .iter()
                        .filter(|t| reference.contains(t))
                        .count()
                        != 1
                    {
                        continue;
                    }
                    let (p, q) = (ctx.point(ids[a]), ctx.point(ids[b]));
                    let along = (q - p).normalize_or_zero();
                    let away = (p + q) / 2.0 - ctx.centroid(triangle);
                    let outward = (away - along * away.dot(along)).normalize_or_zero();
                    if outward == DVec3::ZERO {
                        continue;
                    }
                    let length = p.distance(q);
                    perimeter += length;
                    match runs
                        .iter_mut()
                        .find(|(seen, _)| seen.dot(outward) >= 0.9999)
                    {
                        Some((_, total)) => *total += length,
                        None => runs.push((outward, length)),
                    }
                }
            }
            for (outward, length) in runs {
                if length < 0.1 * perimeter {
                    continue;
                }
                let level = reference_verts
                    .iter()
                    .map(|&id| outward.dot(ctx.point(id)))
                    .fold(f64::MIN, f64::max);
                let (chain, gap) = build(outward, level, &exclude);
                others.push(Candidate {
                    direction: outward,
                    level,
                    what: format!("the {} of the reference face", end_name(outward)),
                    chain,
                    gap,
                });
            }
        }
        LevelTarget::Edge { start, end } => {
            let (start, end) = (DVec3::from_array(*start), DVec3::from_array(*end));
            let nearest = |wanted: DVec3| {
                (0..mesh.vertices.len() as u32)
                    .filter(|&id| ctx.point(id).distance(wanted) <= 1e-3)
                    .min_by(|&l, &r| {
                        ctx.point(l)
                            .distance(wanted)
                            .total_cmp(&ctx.point(r).distance(wanted))
                    })
            };
            let (Some(a), Some(b)) = (nearest(start), nearest(end)) else {
                return reject(
                    "the reference edge does not match an edge of the current mesh; pick it again"
                        .into(),
                );
            };
            let meeting: Vec<usize> = ctx.fans[a as usize]
                .iter()
                .copied()
                .filter(|&t| mesh.triangles[t].contains(&b))
                .collect();
            if meeting.is_empty() {
                return reject(
                    "the reference edge does not match an edge of the current mesh; pick it again"
                        .into(),
                );
            }
            context = "the picked face is levelled with a plane through the reference edge".into();
            let middle = (start + end) / 2.0;
            for normal in plane_normals(&ctx, meeting.iter().copied()) {
                let direction = if normal.dot(middle - face_center) >= 0.0 {
                    normal
                } else {
                    -normal
                };
                let level = direction.dot(middle);
                let (chain, gap) = build(direction, level, &exclude);
                others.push(Candidate {
                    direction,
                    level,
                    what: "the reference edge".into(),
                    chain,
                    gap,
                });
            }
        }
    }

    // Every level the reference offers that the end can reach: its own plane
    // and its ends. One reachable level is taken; of several, a clear winner
    // is, and otherwise the caller is asked. An edge lies in each of its
    // faces' planes, so for an edge the shortest move wins.
    let pool: Vec<Candidate> = own.into_iter().chain(others).collect();
    let listing = pool
        .iter()
        .map(Candidate::summary)
        .collect::<Vec<_>>()
        .join("; ");
    let all_level = pool.iter().all(Candidate::level_already);
    let mut usable: Vec<Candidate> = pool.into_iter().filter(Candidate::usable).collect();
    usable.sort_by(|l, r| l.gap.abs().total_cmp(&r.gap.abs()));
    let from_edge = matches!(target, LevelTarget::Edge { .. });
    let chosen = match usable.len() {
        0 => {
            return if all_level && !listing.is_empty() {
                reject(format!(
                    "the end of the picked face is already level with the reference: {listing}"
                ))
            } else {
                Err(MeshEditError::Ambiguous(format!(
                    "the end of the picked face cannot be levelled with the reference ({context}): no level of the reference could be measured. To move one edge onto another edge or face, use move_mesh_edge with the edge pick."
                )))
            };
        }
        1 => usable.remove(0),
        _ if from_edge || usable[0].gap.abs() * CLEAR_WINNER <= usable[1].gap.abs() => {
            usable.remove(0)
        }
        _ => {
            let named = usable
                .iter()
                .map(Candidate::summary)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(MeshEditError::Ambiguous(format!(
                "cannot tell which level the end of the picked face should reach ({context}): {named}. Pick the reference face that is level with the end, or pass reference_edge."
            )));
        }
    };

    let Candidate {
        direction,
        level,
        what,
        chain,
        gap,
        ..
    } = chosen;
    let verb = if gap > 0.0 { "Raised" } else { "Lowered" };
    let gerund = if gap > 0.0 { "raising" } else { "lowering" };
    let distance = gap.abs();
    let tolerance = chain.tolerance;
    let level_of = |id: u32| direction.dot(ctx.point(id));

    // What moves: the face's own end boundary, the continuation beyond it,
    // and a small flat ledge at the end's height.
    let mut moving: HashSet<u32> = ctx
        .vertices_of(&chain.face)
        .into_iter()
        .filter(|&id| level_of(id) >= chain.face_end - tolerance)
        .collect();
    moving.extend(ctx.vertices_of(&chain.cap));
    let chain_triangles: HashSet<usize> = chain.face.union(&chain.cap).copied().collect();
    let chain_verts = ctx.vertices_of(&chain_triangles);
    let at_end: Vec<u32> = chain_verts
        .iter()
        .copied()
        .filter(|&id| level_of(id) >= chain.end - tolerance)
        .collect();
    let level_flat = |triangle: usize| {
        !chain_triangles.contains(&triangle)
            && !exclude.contains(&triangle)
            && ctx.normals[triangle].dot(direction).abs() >= PARALLEL_COS
            && mesh.triangles[triangle]
                .iter()
                .all(|&id| (level_of(id) - chain.end).abs() <= tolerance)
    };
    let mut ledge: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<usize> = at_end
        .iter()
        .flat_map(|&id| ctx.fans[id as usize].iter().copied())
        .filter(|&t| level_flat(t))
        .collect();
    while let Some(triangle) = queue.pop_front() {
        if !ledge.insert(triangle) {
            continue;
        }
        queue.extend(ctx.across(triangle).into_iter().filter(|&t| level_flat(t)));
    }
    let ledge_area: f64 = ledge.iter().map(|&t| mesh.area(t)).sum();
    if ledge_area > face_area {
        ledge.clear();
    }
    let ledge_verts = ctx.vertices_of(&ledge);
    moving.extend(ledge_verts.iter().copied());
    let follows: HashSet<usize> = chain_triangles.union(&ledge).copied().collect();

    let mut moved: HashMap<u32, DVec3> = HashMap::new();
    let mut ordered: Vec<u32> = moving.iter().copied().collect();
    ordered.sort_unstable();
    for id in ordered {
        let point = ctx.point(id);
        let planes = plane_normals(
            &ctx,
            ctx.fans[id as usize]
                .iter()
                .copied()
                .filter(|t| !follows.contains(t)),
        );
        let slide = match planes.as_slice() {
            [] => Some(direction),
            [plane] => Some(direction - *plane * direction.dot(*plane)).and_then(unit),
            [first, rest @ ..] => rest
                .iter()
                .find(|other| first.dot(**other).abs() < 0.9999)
                .and_then(|second| unit(first.cross(*second)))
                .map(|line| {
                    if line.dot(direction) < 0.0 {
                        -line
                    } else {
                        line
                    }
                })
                .filter(|line| planes.iter().all(|plane| line.dot(*plane).abs() <= 1e-3))
                .or_else(|| {
                    // Every plane parallel: one plane's slide serves.
                    rest.iter()
                        .all(|other| first.dot(*other).abs() >= 0.9999)
                        .then(|| direction - *first * direction.dot(*first))
                        .and_then(unit)
                }),
        };
        let Some(slide) = slide.filter(|slide| slide.dot(direction) >= MIN_SLIDE) else {
            let faces = planes
                .iter()
                .map(|plane| tuple(*plane))
                .collect::<Vec<_>>()
                .join(", ");
            return reject(format!(
                "{gerund} the end of the picked face {} mm along {} is blocked at {}: the vertex lies on faces with normals {faces}, and no direction inside them gains height toward {}",
                round3(distance),
                tuple(direction),
                tuple(point),
                where_is(direction, level)
            ));
        };
        let reach = if level_of(id) >= chain.end - tolerance {
            level - level_of(id)
        } else {
            gap
        };
        moved.insert(id, point + slide * (reach / slide.dot(direction)));
    }
    if moved.is_empty() {
        return reject("the end of the picked face has no vertices to move".into());
    }
    let edited = commit_moves_collapsing(
        mesh,
        moved,
        &format!(
            "{gerund} the end of the picked face {} mm",
            round3(distance)
        ),
    )?;
    let reading = format!(
        "{verb} the end of the picked face by {distance:.3} mm along {} to level with {what} at {}.",
        tuple(direction),
        where_is(direction, level)
    );
    Ok((edited, reading))
}

fn unit(vector: DVec3) -> Option<DVec3> {
    (vector.length() > 1e-9).then(|| vector.normalize())
}
