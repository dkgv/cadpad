//! Triangulation of one trimmed STEP face patch in parameter space.
//!
//! Boundary samples are used exactly as given and never split, so faces that
//! share an edge meet without cracks. Inside the boundary a curved patch is
//! refined until its triangles follow the surface.
use super::step_geometry::{Point3, Surface, Vector3};
use spade::handles::FixedVertexHandle;
use std::collections::HashMap;

use spade::{
    ConstrainedDelaunayTriangulation, Point2, PositionInTriangulation, Triangulation,
    mitigate_underflow,
};

/// Allowed distance between a triangle and its surface, relative to the
/// diagonal of the patch's boundary.
const RELATIVE_CHORD: f64 = 1e-4;
const MAX_REFINE_POINTS: usize = 200_000;
const MAX_REFINE_PASSES: usize = 40;

/// A trimming loop: matching parameter-space and 3D samples.
pub(super) struct PatchLoop {
    pub uv: Vec<[f64; 2]>,
    pub points: Vec<Point3>,
}

type Cdt = ConstrainedDelaunayTriangulation<Point2<f64>>;

fn sub(a: Point3, b: Point3) -> Vector3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: Vector3, b: Vector3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vector3, b: Vector3) -> Vector3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: Vector3) -> f64 {
    dot(a, a).sqrt()
}

/// Triangulate the region enclosed by `loops` (even-odd). Triangles wind
/// counter-clockwise in `(u, v)`, or clockwise when `flip` is set.
pub(super) fn triangulate(surface: &Surface, loops: &[PatchLoop], flip: bool) -> Vec<[Point3; 3]> {
    let Some(mut patch) = Patch::new(surface, loops) else {
        return Vec::new();
    };
    if !matches!(surface, Surface::Plane(_)) {
        patch.refine();
    }
    patch.triangles(flip)
}

struct Patch<'a> {
    surface: &'a Surface,
    /// Millimetres per parameter unit, so Delaunay sees roughly true shapes.
    scale: [f64; 2],
    cdt: Cdt,
    /// 3D position of each triangulation vertex, by handle index.
    points: Vec<Point3>,
    /// Scaled boundary loops, for the inside test.
    outlines: Vec<Vec<[f64; 2]>>,
    /// How often the loops run along each constraint edge, by its two vertex
    /// indices (lowest first).
    crossings: HashMap<(usize, usize), usize>,
    /// Every boundary segment is an edge of the triangulation.
    intact: bool,
    chord: f64,
}

impl<'a> Patch<'a> {
    fn new(surface: &'a Surface, loops: &[PatchLoop]) -> Option<Self> {
        let scale = parameter_scale(surface, loops);
        let mut positions: Vec<Point2<f64>> = Vec::new();
        let mut points = Vec::new();
        let mut known: HashMap<[u64; 2], usize> = HashMap::new();
        let mut rings = Vec::with_capacity(loops.len());
        for patch_loop in loops {
            let mut ring = Vec::with_capacity(patch_loop.uv.len());
            for (uv, point) in patch_loop.uv.iter().zip(&patch_loop.points) {
                let at = mitigate_underflow(Point2::new(uv[0] * scale[0], uv[1] * scale[1]));
                // Adding zero turns -0.0 into 0.0.
                let key = [(at.x + 0.0).to_bits(), (at.y + 0.0).to_bits()];
                let id = *known.entry(key).or_insert_with(|| {
                    positions.push(at);
                    points.push(*point);
                    positions.len() - 1
                });
                if ring.last() != Some(&id) {
                    ring.push(id);
                }
            }
            rings.push(ring);
        }
        if positions.len() < 3 {
            return None;
        }
        let outlines = rings
            .iter()
            .map(|ring| {
                ring.iter()
                    .map(|&id| [positions[id].x, positions[id].y])
                    .collect()
            })
            .collect();
        let mut cdt = Cdt::bulk_load_cdt(positions, Vec::new()).ok()?;
        let handles: Vec<FixedVertexHandle> = cdt.fixed_vertices().collect();
        if handles.len() != points.len() {
            return None;
        }
        let mut crossings: HashMap<(usize, usize), usize> = HashMap::new();
        let mut intact = true;
        for ring in &rings {
            for index in 0..ring.len() {
                let (from, to) = (
                    handles[ring[index]],
                    handles[ring[(index + 1) % ring.len()]],
                );
                if from == to {
                    continue;
                }
                let edges = cdt.try_add_constraint(from, to);
                intact &= !edges.is_empty();
                for edge in edges {
                    let [a, b] = cdt.directed_edge(edge).vertices().map(|v| v.index());
                    *crossings.entry((a.min(b), a.max(b))).or_default() += 1;
                }
            }
        }
        Some(Self {
            surface,
            scale,
            cdt,
            points,
            outlines,
            crossings,
            intact,
            chord: RELATIVE_CHORD * diagonal(loops),
        })
    }

    fn insert(&mut self, at: [f64; 2], point: Point3, near: FixedVertexHandle) {
        let position = mitigate_underflow(Point2::new(at[0], at[1]));
        if let Ok(handle) = self.cdt.insert_with_hint(position, near)
            && handle.index() == self.points.len()
        {
            self.points.push(point);
        }
    }

    fn surface_point(&self, at: [f64; 2]) -> Point3 {
        self.surface
            .point_at(at[0] / self.scale[0], at[1] / self.scale[1])
    }

    /// Whether each face lies in the trimmed region, by face index.
    fn inside(&self) -> Vec<bool> {
        let mut inside = vec![false; self.cdt.num_all_faces()];
        if !self.intact {
            for face in self.cdt.inner_faces() {
                let [a, b, c] = face.positions();
                inside[face.fix().index()] =
                    self.encloses([(a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0]);
            }
            return inside;
        }
        // Walk in from outside; crossing the boundary changes sides. This needs
        // no coordinates, so slivers along a straight boundary are safe.
        let mut seen = vec![false; inside.len()];
        let mut stack = Vec::new();
        let cross = |from: bool, edge: spade::handles::DirectedEdgeHandle<'_, _, _, _, _>| {
            let [a, b] = edge.vertices().map(|vertex| vertex.index());
            let times = self.crossings.get(&(a.min(b), a.max(b))).copied();
            from ^ (edge.is_constraint_edge() && times.unwrap_or(0) % 2 == 1)
        };
        for edge in self.cdt.convex_hull() {
            // Hull edges face outwards; the triangle is on the other side.
            for edge in [edge, edge.rev()] {
                if let Some(face) = edge.face().as_inner()
                    && !seen[face.index()]
                {
                    seen[face.index()] = true;
                    inside[face.index()] = cross(false, edge);
                    stack.push(face);
                }
            }
        }
        while let Some(face) = stack.pop() {
            let from = inside[face.index()];
            for edge in face.adjacent_edges() {
                if let Some(next) = edge.rev().face().as_inner()
                    && !seen[next.index()]
                {
                    seen[next.index()] = true;
                    inside[next.index()] = cross(from, edge);
                    stack.push(next);
                }
            }
        }
        inside
    }

    /// Even-odd test, used only when the loops cross themselves.
    fn encloses(&self, at: [f64; 2]) -> bool {
        let mut inside = false;
        for outline in &self.outlines {
            let Some(mut previous) = outline.last().copied() else {
                continue;
            };
            for &current in outline {
                if (current[1] > at[1]) != (previous[1] > at[1]) {
                    let x = previous[0]
                        + (at[1] - previous[1]) * (current[0] - previous[0])
                            / (current[1] - previous[1]);
                    if at[0] < x {
                        inside = !inside;
                    }
                }
                previous = current;
            }
        }
        inside
    }

    /// Insert surface points until every triangle is within `chord` of the
    /// surface at its centroid and at the middle of its free edges.
    fn refine(&mut self) {
        let budget = self.points.len() + MAX_REFINE_POINTS;
        for _ in 0..MAX_REFINE_PASSES {
            let inside = self.inside();
            let mut candidates: Vec<(f64, [f64; 2], FixedVertexHandle)> = Vec::new();
            for face in self.cdt.inner_faces() {
                if !inside[face.fix().index()] {
                    continue;
                }
                let corners = face.vertices().map(|vertex| vertex.fix());
                let [a, b, c] = face.positions();
                let mut consider = |at: [f64; 2]| {
                    let error = self.deviation(corners, self.surface_point(at));
                    if error > self.chord {
                        candidates.push((error, at, corners[0]));
                    }
                };
                consider([(a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0]);
                for edge in face.adjacent_edges() {
                    if !edge.is_constraint_edge() {
                        let [p, q] = edge.positions();
                        consider([(p.x + q.x) / 2.0, (p.y + q.y) / 2.0]);
                    }
                }
            }
            candidates.sort_by(|left, right| right.0.total_cmp(&left.0));
            let before = self.points.len();
            for (_, at, near) in candidates {
                if self.points.len() >= budget {
                    return;
                }
                // Earlier insertions in this pass may already have fixed it.
                let face = match self.cdt.locate_with_hint(Point2::new(at[0], at[1]), near) {
                    PositionInTriangulation::OnFace(face) => face,
                    PositionInTriangulation::OnEdge(edge) => {
                        let edge = self.cdt.directed_edge(edge);
                        if edge.is_constraint_edge() {
                            continue;
                        }
                        match edge.face().as_inner() {
                            Some(face) => face.fix(),
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                let corners = self.cdt.face(face).vertices().map(|vertex| vertex.fix());
                let point = self.surface_point(at);
                if point.iter().all(|value| value.is_finite())
                    && self.deviation(corners, point) > self.chord
                {
                    self.insert(at, point, near);
                }
            }
            if self.points.len() == before {
                return;
            }
        }
    }

    /// Distance from `point` to the plane of a triangle, or to its longest
    /// side when the triangle has no area.
    fn deviation(&self, corners: [FixedVertexHandle; 3], point: Point3) -> f64 {
        let [a, b, c] = corners.map(|corner| self.points[corner.index()]);
        let offset = sub(point, a);
        let sides = [sub(b, a), sub(c, b), sub(a, c)];
        let longest = sides.map(norm).into_iter().fold(0.0, f64::max);
        let normal = cross(sides[0], sub(c, a));
        let length = norm(normal);
        if length > 1e-9 * longest * longest {
            return (dot(offset, normal) / length).abs();
        }
        let (origin, side) = [(a, sides[0]), (b, sides[1]), (c, sides[2])]
            .into_iter()
            .max_by(|left, right| norm(left.1).total_cmp(&norm(right.1)))
            .expect("three sides");
        let size = norm(side);
        if size > 0.0 {
            norm(cross(sub(point, origin), side)) / size
        } else {
            norm(offset)
        }
    }

    fn triangles(&self, flip: bool) -> Vec<[Point3; 3]> {
        let inside = self.inside();
        self.cdt
            .inner_faces()
            .filter(|face| inside[face.fix().index()])
            .map(|face| {
                let [a, b, c] = face
                    .vertices()
                    .map(|vertex| self.points[vertex.fix().index()]);
                if flip { [a, c, b] } else { [a, b, c] }
            })
            // At a pole several parameter points share one position.
            .filter(|[a, b, c]| a != b && b != c && c != a)
            .collect()
    }
}

fn parameter_scale(surface: &Surface, loops: &[PatchLoop]) -> [f64; 2] {
    let (mut u, mut v, mut count) = (0.0, 0.0, 0.0);
    for uv in loops.iter().flat_map(|patch_loop| &patch_loop.uv) {
        let (du, dv) = surface.first_derivatives(uv[0], uv[1]);
        let (du, dv) = (norm(du), norm(dv));
        if du.is_finite() && dv.is_finite() {
            u += du;
            v += dv;
            count += 1.0;
        }
    }
    [u, v].map(|sum| {
        let mean = sum / count;
        if mean.is_finite() && mean > 1e-12 {
            mean
        } else {
            1.0
        }
    })
}

fn diagonal(loops: &[PatchLoop]) -> f64 {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for point in loops.iter().flat_map(|patch_loop| &patch_loop.points) {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    norm(sub(max, min))
}
