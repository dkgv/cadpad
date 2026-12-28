//! Exact kernel-topology builders for the candidate worker's analytic shapes.
//!
//! [`to_brep`] turns a supported legacy [`Shape`] into a [`BrepShape`] with
//! typed surfaces and curves, pcurves on every edge use whose pcurve is exactly
//! representable (lines in parameter space), and seam edges carrying two
//! opposite-orientation pcurves. Persistent roles are carried over generically:
//! the source shape's `feature_roles()` are attached to the kernel face whose
//! `FaceInfo` (surface type, center, normal, radius, area) matches exactly one
//! source face. Anything that cannot be converted or matched returns `None`
//! and the caller keeps the legacy path.
//!
//! Conventions (OCC style, matching the kernel validity checker): a face's
//! loops run counter-clockwise about the surface's natural normal; the face
//! occurrence is `Reversed` when that normal points into the material.

use crate::brep::{BrepShape, MATCH_TOLERANCE, dr};
use crate::geometry::Mat3;
use crate::primitives::{ConeShape, CylinderShape, FaceInfo, Shape, SphereShape};
use crate::profile::{ExtrudeShape, ProfileSegment, RevolveShape};
use crate::sweep_loft::HelixSweepShape;
use cadpad_kernel::curves::{Arc as KArc, Circle, Ellipse, Helix};
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, curve_handle, surface_handle};
use cadpad_kernel::math::{
    Axis3, Direction3, Point2, Point3, Quaternion, Transform3, Vector3,
};
use cadpad_kernel::surfaces::{
    Cone, Cylinder, HelicalSurface, ParameterCurve, Plane, Sphere, Torus,
};
use cadpad_kernel::topology::{Orientation, Shape as KShape, ShapeId, Topology};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Vertex merge distance. Must stay below the topology confusion tolerance so
/// a merged vertex still lies on every curve end that produced it.
const VERTEX_TOLERANCE: f64 = 5.0e-8;
/// Relative area agreement required between a source face and a kernel face.
const AREA_RELATIVE: f64 = 1.0e-6;

fn p3(a: [f64; 3]) -> Point3 {
    Point3::new(a[0], a[1], a[2])
}

fn v3(a: [f64; 3]) -> Vector3 {
    Vector3::new(a[0], a[1], a[2])
}

fn d3(a: [f64; 3]) -> Option<Direction3> {
    Direction3::new(v3(a))
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(a: [f64; 3], f: f64) -> [f64; 3] {
    [a[0] * f, a[1] * f, a[2] * f]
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

fn neg3(a: [f64; 3]) -> [f64; 3] {
    [-a[0], -a[1], -a[2]]
}

// ---------------------------------------------------------------------------
// Topology builder
// ---------------------------------------------------------------------------

struct EdgeRecord {
    shape: KShape,
    curve: CurveGeom,
    start: Point3,
    end: Point3,
}

/// One edge use in a loop. `pcurve` runs along the forward direction of the
/// edge curve.
#[derive(Clone)]
struct Use {
    edge: usize,
    forward: bool,
    pcurve: Option<ParameterCurve>,
}

impl Use {
    fn plain(edge: usize, forward: bool) -> Self {
        Self {
            edge,
            forward,
            pcurve: None,
        }
    }

    fn with(edge: usize, forward: bool, start: [f64; 2], end: [f64; 2]) -> Self {
        Self {
            edge,
            forward,
            pcurve: Some(ParameterCurve::line(
                Point2::new(start[0], start[1]),
                Point2::new(end[0], end[1]),
            )),
        }
    }
}

struct Builder {
    topology: Topology,
    vertices: Vec<(Point3, KShape)>,
    edges: Vec<EdgeRecord>,
    /// Indices into `vertices` by grid cell, see [`grid_cell`].
    vertex_cells: HashMap<(i64, i64, i64), Vec<usize>>,
    /// Indices of segment `edges` by the grid cell of each end.
    segment_cells: HashMap<(i64, i64, i64), Vec<usize>>,
}

/// Grid cell of side `2 * VERTEX_TOLERANCE` holding `point`: points within
/// tolerance of it lie in the 27 cells around.
fn grid_cell(point: Point3) -> (i64, i64, i64) {
    let side = 2.0 * VERTEX_TOLERANCE;
    (
        (point.x / side).floor() as i64,
        (point.y / side).floor() as i64,
        (point.z / side).floor() as i64,
    )
}

/// Entries of `cells` in the 27 cells around `point`, in increasing order.
fn grid_neighbours(cells: &HashMap<(i64, i64, i64), Vec<usize>>, point: Point3) -> Vec<usize> {
    let (x, y, z) = grid_cell(point);
    let mut out = Vec::new();
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                if let Some(bucket) = cells.get(&(x + dx, y + dy, z + dz)) {
                    out.extend_from_slice(bucket);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl Builder {
    fn new() -> Self {
        Self {
            topology: Topology::new(),
            vertices: Vec::new(),
            edges: Vec::new(),
            vertex_cells: HashMap::new(),
            segment_cells: HashMap::new(),
        }
    }

    /// The first vertex within tolerance of `point`, or a new one.
    fn vertex(&mut self, point: Point3) -> KShape {
        for index in grid_neighbours(&self.vertex_cells, point) {
            let (existing, shape) = self.vertices[index];
            if existing.distance(point) <= VERTEX_TOLERANCE {
                return shape;
            }
        }
        let shape = self.topology.add_vertex(point);
        self.vertex_cells.entry(grid_cell(point)).or_default().push(self.vertices.len());
        self.vertices.push((point, shape));
        shape
    }

    /// Add an edge along `curve` over `range`; vertices come from the curve.
    fn edge(&mut self, curve: CurveGeom, range: (f64, f64)) -> Option<usize> {
        let start = curve.eval(range.0);
        let end = curve.eval(range.1);
        let start_vertex = self.vertex(start);
        let end_vertex = self.vertex(end);
        let shape = self
            .topology
            .add_edge(curve_handle(curve.clone()), range, start_vertex, end_vertex)
            .ok()?;
        if matches!(curve, CurveGeom::Segment { .. }) {
            let index = self.edges.len();
            self.segment_cells.entry(grid_cell(start)).or_default().push(index);
            let end_cell = grid_cell(end);
            if end_cell != grid_cell(start) {
                self.segment_cells.entry(end_cell).or_default().push(index);
            }
        }
        self.edges.push(EdgeRecord {
            shape,
            curve,
            start,
            end,
        });
        Some(self.edges.len() - 1)
    }

    fn segment(&mut self, start: [f64; 3], end: [f64; 3]) -> Option<usize> {
        self.edge(
            CurveGeom::Segment {
                start: p3(start),
                end: p3(end),
            },
            (0.0, 1.0),
        )
    }

    /// Find the line edge between two points (either direction) or create it.
    /// Returns the edge and whether travelling `a -> b` follows the edge.
    fn line_between(&mut self, a: [f64; 3], b: [f64; 3]) -> Option<(usize, bool)> {
        let (pa, pb) = (p3(a), p3(b));
        // A match has an end within tolerance of `pa`, so it is indexed in a
        // cell around `pa`; candidates come in edge order, as a scan would.
        for index in grid_neighbours(&self.segment_cells, pa) {
            let record = &self.edges[index];
            if record.start.distance(pa) <= VERTEX_TOLERANCE
                && record.end.distance(pb) <= VERTEX_TOLERANCE
            {
                return Some((index, true));
            }
            if record.start.distance(pb) <= VERTEX_TOLERANCE
                && record.end.distance(pa) <= VERTEX_TOLERANCE
            {
                return Some((index, false));
            }
        }
        self.segment(a, b).map(|index| (index, true))
    }

    /// Edge use on a planar face; line edges get an exact pcurve.
    fn plane_use(&self, edge: usize, forward: bool, plane: &Plane) -> Use {
        let record = &self.edges[edge];
        let pcurve = match record.curve {
            CurveGeom::Segment { .. } | CurveGeom::Line(_) => {
                let uv = |point: Point3| {
                    let d = point - plane.origin;
                    Point2::new(d.dot(plane.x_axis.as_vector()), d.dot(plane.y_axis()))
                };
                Some(ParameterCurve::line(uv(record.start), uv(record.end)))
            }
            _ => None,
        };
        Use {
            edge,
            forward,
            pcurve,
        }
    }

    fn face(
        &mut self,
        surface: SurfaceGeom,
        reversed: bool,
        loops: &[Vec<Use>],
    ) -> Option<KShape> {
        let mut wires = Vec::with_capacity(loops.len());
        for uses in loops {
            let edges: Vec<KShape> = uses
                .iter()
                .map(|u| self.edges[u.edge].shape.with_orientation(orientation(u.forward)))
                .collect();
            wires.push(self.topology.add_wire(&edges).ok()?);
        }
        let (outer, inner) = wires.split_first()?;
        let face = self
            .topology
            .add_face(Some(surface_handle(surface)), *outer, inner)
            .ok()?;
        for uses in loops {
            for u in uses {
                if let Some(pcurve) = &u.pcurve {
                    self.topology
                        .attach_oriented_pcurve(
                            face.id(),
                            self.edges[u.edge].shape.id(),
                            orientation(u.forward),
                            pcurve.clone(),
                        )
                        .ok()?;
                }
            }
        }
        Some(if reversed {
            face.with_orientation(Orientation::Reversed)
        } else {
            face
        })
    }

    fn finish(mut self, faces: &[KShape]) -> Option<(Topology, KShape)> {
        let shell = self.topology.add_shell(faces).ok()?;
        let solid = self.topology.add_solid(&[shell]).ok()?;
        Some((self.topology, solid))
    }
}

fn orientation(forward: bool) -> Orientation {
    if forward {
        Orientation::Forward
    } else {
        Orientation::Reversed
    }
}

fn plane_surface(origin: [f64; 3], normal: [f64; 3], x_hint: [f64; 3]) -> Option<Plane> {
    Plane::with_x_axis(p3(origin), d3(normal)?, d3(x_hint)?)
}

// ---------------------------------------------------------------------------
// Primitive recipes
// ---------------------------------------------------------------------------

fn build_box(shape: &crate::geometry::BoxShape) -> Option<(Topology, KShape)> {
    let mut builder = Builder::new();
    let mut faces = Vec::with_capacity(6);
    for index in 0..6 {
        let corners = shape.face_corners(index);
        let normal = crate::geometry::BoxShape::face_normals()[index];
        let x_hint = [
            corners[1][0] - corners[0][0],
            corners[1][1] - corners[0][1],
            corners[1][2] - corners[0][2],
        ];
        let plane = plane_surface(corners[0], normal, x_hint)?;
        let mut uses = Vec::with_capacity(4);
        for slot in 0..4 {
            let (edge, forward) =
                builder.line_between(corners[slot], corners[(slot + 1) % 4])?;
            uses.push(builder.plane_use(edge, forward, &plane));
        }
        faces.push(builder.face(SurfaceGeom::Plane(plane), false, &[uses])?);
    }
    builder.finish(&faces)
}

fn circle_edge(
    builder: &mut Builder,
    center: [f64; 3],
    normal: [f64; 3],
    x_axis: [f64; 3],
    radius: f64,
) -> Option<usize> {
    let circle = Circle::with_x_axis(p3(center), d3(normal)?, d3(x_axis)?, radius)?;
    builder.edge(CurveGeom::Circle(circle), (0.0, TAU))
}

fn build_cylinder(shape: &CylinderShape) -> Option<(Topology, KShape)> {
    let (u, _v, d) = shape.axis.basis();
    let r = shape.radius;
    let h = shape.height;
    let top = add3(shape.base, scale3(d, h));
    let mut builder = Builder::new();
    let bottom_circle = circle_edge(&mut builder, shape.base, d, u, r)?;
    let top_circle = circle_edge(&mut builder, top, d, u, r)?;
    let seam = builder.segment(
        add3(shape.base, scale3(u, r)),
        add3(top, scale3(u, r)),
    )?;
    let lateral = Cylinder::with_x_axis(p3(shape.base), d3(d)?, d3(u)?, r)?;
    let lateral_face = builder.face(
        SurfaceGeom::Cylinder(lateral),
        false,
        &[vec![
            Use::with(bottom_circle, true, [0.0, 0.0], [TAU, 0.0]),
            Use::with(seam, true, [TAU, 0.0], [TAU, h]),
            Use::with(top_circle, false, [0.0, h], [TAU, h]),
            Use::with(seam, false, [0.0, 0.0], [0.0, h]),
        ]],
    )?;
    let top_plane = plane_surface(top, d, u)?;
    let top_face = builder.face(
        SurfaceGeom::Plane(top_plane),
        false,
        &[vec![Use::plain(top_circle, true)]],
    )?;
    let bottom_plane = plane_surface(shape.base, neg3(d), u)?;
    let bottom_face = builder.face(
        SurfaceGeom::Plane(bottom_plane),
        false,
        &[vec![Use::plain(bottom_circle, false)]],
    )?;
    builder.finish(&[lateral_face, top_face, bottom_face])
}

/// Both rims use the kernel's direct cylinder rim fillet so the worker and
/// native kernel share one toroidal construction path and pcurve seam layout.
pub(crate) fn rounded_cylinder(shape: &CylinderShape, f: f64, id: &str) -> Option<BrepShape> {
    let center = p3(shape.base);
    let axis = d3(shape.axis.direction())?;
    let result = cadpad_kernel::fillet::fillet_cylinder_rim(
        center,
        axis,
        shape.radius,
        shape.height,
        true,
        true,
        f,
    )
    .ok()?;
    let solid = *result.stitch.solids.first()?;
    let traversal = result.stitch.topology.traverse(solid)?;
    let mut roles: BTreeMap<ShapeId, Vec<String>> = BTreeMap::new();
    for face_id in &traversal.faces {
        let face = KShape::new(*face_id, Orientation::Forward, Transform3::IDENTITY);
        let geom = cadpad_kernel::geom::face_surface_geom(&result.stitch.topology, face)?;
        let role = match geom {
            SurfaceGeom::Cylinder(_) => vec![format!("{}/side", shape.feature_id)],
            SurfaceGeom::Plane(plane) if plane.normal.dot(axis) > 0.0 => {
                vec![format!("{}/top", shape.feature_id), "top".to_owned()]
            }
            SurfaceGeom::Plane(_) => {
                vec![format!("{}/bottom", shape.feature_id), "bottom".to_owned()]
            }
            SurfaceGeom::Torus(_) => vec![format!("{id}/surface")],
            _ => return None,
        };
        roles.insert(*face_id, role);
    }
    BrepShape::new(id, result.stitch.topology, solid, roles).ok()
}

fn build_cone(shape: &ConeShape) -> Option<(Topology, KShape)> {
    let (r0, r1) = (shape.bottom_radius, shape.top_radius);
    if !(r0 >= 0.0 && r1 >= 0.0) || (r0 - r1).abs() <= 1.0e-9 || r0.max(r1) <= 0.0 {
        return None;
    }
    let (u, _v, d) = shape.axis.basis();
    let h = shape.height;
    let top = add3(shape.base, scale3(d, h));
    let widening = r1 > r0;
    let axis = if widening { d } else { neg3(d) };
    let (small_center, small_radius, big_center, big_radius) = if widening {
        (shape.base, r0, top, r1)
    } else {
        (top, r1, shape.base, r0)
    };
    let tangent = (big_radius - small_radius) / h;
    let half_angle = tangent.atan();
    let v_small = small_radius / tangent;
    let v_big = big_radius / tangent;
    let apex = add3(small_center, scale3(axis, -v_small));
    let cone = Cone::with_x_axis(p3(apex), d3(axis)?, d3(u)?, half_angle)?;
    let x = dr(cone.x_axis);

    let mut builder = Builder::new();
    let small_circle = if small_radius > 0.0 {
        Some(circle_edge(&mut builder, small_center, axis, x, small_radius)?)
    } else {
        None
    };
    let big_circle = circle_edge(&mut builder, big_center, axis, x, big_radius)?;
    let seam_start = if small_radius > 0.0 {
        add3(small_center, scale3(x, small_radius))
    } else {
        apex
    };
    let seam = builder.segment(seam_start, add3(big_center, scale3(x, big_radius)))?;

    let mut lateral_loop = Vec::new();
    if let Some(small) = small_circle {
        lateral_loop.push(Use::with(small, true, [0.0, v_small], [TAU, v_small]));
        lateral_loop.push(Use::with(seam, true, [TAU, v_small], [TAU, v_big]));
        lateral_loop.push(Use::with(big_circle, false, [0.0, v_big], [TAU, v_big]));
        lateral_loop.push(Use::with(seam, false, [0.0, v_small], [0.0, v_big]));
    } else {
        lateral_loop.push(Use::with(seam, true, [TAU, 0.0], [TAU, v_big]));
        lateral_loop.push(Use::with(big_circle, false, [0.0, v_big], [TAU, v_big]));
        lateral_loop.push(Use::with(seam, false, [0.0, 0.0], [0.0, v_big]));
    }
    let lateral = builder.face(SurfaceGeom::Cone(cone), false, &[lateral_loop])?;

    // Source face order: side, top cap (if any), bottom cap (if any).
    let mut faces = vec![lateral];
    let top_is_big = widening;
    for at_top in [true, false] {
        let (circle, center, radius, outward) = if at_top == top_is_big {
            (Some(big_circle), big_center, big_radius, axis)
        } else {
            (small_circle, small_center, small_radius, neg3(axis))
        };
        let Some(circle) = circle else { continue };
        if radius <= 0.0 {
            continue;
        }
        let plane = plane_surface(center, outward, x)?;
        // The circle is oriented about +axis; a cap facing -axis walks it
        // backwards.
        let forward = dot3(outward, axis) > 0.0;
        faces.push(builder.face(
            SurfaceGeom::Plane(plane),
            false,
            &[vec![Use::plain(circle, forward)]],
        )?);
    }
    builder.finish(&faces)
}

fn build_sphere(shape: &SphereShape) -> Option<(Topology, KShape)> {
    let center = p3(shape.center);
    let sphere = Sphere::with_x_axis(center, Direction3::Z, Direction3::X, shape.radius)?;
    // Meridian at longitude 0 from the south to the north pole, parameterized
    // by latitude.
    let meridian = Circle::with_x_axis(
        center,
        d3([0.0, -1.0, 0.0])?,
        Direction3::X,
        shape.radius,
    )?;
    let mut builder = Builder::new();
    let south_pt = add3(shape.center, [0.0, 0.0, -shape.radius]);
    let north_pt = add3(shape.center, [0.0, 0.0, shape.radius]);
    let south_pole = builder.segment(south_pt, south_pt)?;
    let north_pole = builder.segment(north_pt, north_pt)?;
    let seam = builder.edge(
        CurveGeom::Arc(KArc::new(meridian, -FRAC_PI_2, PI)),
        (-FRAC_PI_2, FRAC_PI_2),
    )?;
    let face = builder.face(
        SurfaceGeom::Sphere(sphere),
        false,
        &[vec![
            Use::with(south_pole, true, [0.0, -FRAC_PI_2], [TAU, -FRAC_PI_2]),
            Use::with(seam, true, [TAU, -FRAC_PI_2], [TAU, FRAC_PI_2]),
            Use::with(north_pole, false, [0.0, FRAC_PI_2], [TAU, FRAC_PI_2]),
            Use::with(seam, false, [0.0, -FRAC_PI_2], [0.0, FRAC_PI_2]),
        ]],
    )?;
    builder.finish(&[face])
}

/// Exact B-rep solid for a coaxial circular loft (`loft.general().is_none()`):
/// planar end caps plus one cone or cylinder lateral face per consecutive
/// section pair, sharing circle edges oriented consistently about `+d`.
fn build_circular_loft_brep(loft: &crate::sweep_loft::LoftShape) -> Option<BrepShape> {
    if loft.general().is_some() || loft.sections.len() < 2 {
        return None;
    }
    let (u, _v, d) = if (loft.axis[2].abs() - 1.0).abs() <= 1.0e-9 {
        let axis = if loft.axis[2] > 0.0 {
            crate::primitives::Axis::Z
        } else {
            crate::primitives::Axis::NegZ
        };
        axis.basis()
    } else if (loft.axis[0].abs() - 1.0).abs() <= 1.0e-9 {
        let axis = if loft.axis[0] > 0.0 {
            crate::primitives::Axis::X
        } else {
            crate::primitives::Axis::NegX
        };
        axis.basis()
    } else if (loft.axis[1].abs() - 1.0).abs() <= 1.0e-9 {
        let axis = if loft.axis[1] > 0.0 {
            crate::primitives::Axis::Y
        } else {
            crate::primitives::Axis::NegY
        };
        axis.basis()
    } else {
        loft.basis()
    };
    let mut builder = Builder::new();
    let mut circles = Vec::with_capacity(loft.sections.len());
    let mut centers = Vec::with_capacity(loft.sections.len());
    for section in &loft.sections {
        if !(section.radius.is_finite() && section.radius > 0.0) {
            return None;
        }
        let center = add3(loft.base, scale3(d, section.t));
        circles.push(circle_edge(&mut builder, center, d, u, section.radius)?);
        centers.push(center);
    }

    let last = loft.sections.len() - 1;
    let bottom_plane = plane_surface(centers[0], neg3(d), u)?;
    let bottom_face = builder.face(
        SurfaceGeom::Plane(bottom_plane),
        false,
        &[vec![Use::plain(circles[0], false)]],
    )?;
    let top_plane = plane_surface(centers[last], d, u)?;
    let top_face = builder.face(
        SurfaceGeom::Plane(top_plane),
        false,
        &[vec![Use::plain(circles[last], true)]],
    )?;

    // Source face order: start cap (0), end cap (1), lateral bands (2..).
    let mut faces = Vec::with_capacity(2 + last);
    faces.push(bottom_face);
    faces.push(top_face);

    for i in 0..last {
        let (r0, t0, c0) = (loft.sections[i].radius, loft.sections[i].t, centers[i]);
        let (r1, t1, c1) = (loft.sections[i + 1].radius, loft.sections[i + 1].t, centers[i + 1]);
        let h = t1 - t0;
        if !(h > 0.0) {
            return None;
        }
        let seam = builder.segment(add3(c0, scale3(u, r0)), add3(c1, scale3(u, r1)))?;
        let lateral = if (r1 - r0).abs() <= 1.0e-9 {
            let cyl = Cylinder::with_x_axis(p3(c0), d3(d)?, d3(u)?, r0)?;
            builder.face(
                SurfaceGeom::Cylinder(cyl),
                false,
                &[vec![
                    Use::with(circles[i], true, [0.0, 0.0], [TAU, 0.0]),
                    Use::with(seam, true, [TAU, 0.0], [TAU, h]),
                    Use::with(circles[i + 1], false, [0.0, h], [TAU, h]),
                    Use::with(seam, false, [0.0, 0.0], [0.0, h]),
                ]],
            )?
        } else if r1 > r0 {
            let tangent = (r1 - r0) / h;
            let v0 = r0 / tangent;
            let v1 = r1 / tangent;
            let apex = add3(c0, scale3(d, -v0));
            let cone = Cone::with_x_axis(p3(apex), d3(d)?, d3(u)?, tangent.atan())?;
            builder.face(
                SurfaceGeom::Cone(cone),
                false,
                &[vec![
                    Use::with(circles[i], true, [0.0, v0], [TAU, v0]),
                    Use::with(seam, true, [TAU, v0], [TAU, v1]),
                    Use::with(circles[i + 1], false, [0.0, v1], [TAU, v1]),
                    Use::with(seam, false, [0.0, v0], [0.0, v1]),
                ]],
            )?
        } else {
            let tangent = (r0 - r1) / h;
            let v_big = r0 / tangent;
            let v_small = r1 / tangent;
            let apex = add3(c1, scale3(d, v_small));
            let cone = Cone::with_x_axis(p3(apex), d3(neg3(d))?, d3(u)?, tangent.atan())?;
            builder.face(
                SurfaceGeom::Cone(cone),
                false,
                &[vec![
                    Use::with(circles[i], true, [TAU, v_big], [0.0, v_big]),
                    Use::with(seam, true, [0.0, v_big], [0.0, v_small]),
                    Use::with(circles[i + 1], false, [TAU, v_small], [0.0, v_small]),
                    Use::with(seam, false, [TAU, v_big], [TAU, v_small]),
                ]],
            )?
        };
        faces.push(lateral);
    }

    let (topology, root) = builder.finish(&faces)?;
    let mut roles = BTreeMap::new();
    for (index, face) in faces.iter().enumerate() {
        let name = match index {
            0 => format!("{}/start", loft.feature_id),
            1 => format!("{}/end", loft.feature_id),
            _ => format!("{}/side", loft.feature_id),
        };
        roles.insert(face.id(), vec![name]);
    }
    BrepShape::new(&loft.feature_id, topology, root, roles).ok()
}

/// Hermite least-squares degree-7 Bezier approximation of `cos(pi/2 * s)` on
/// `[0, 1]` (exact endpoints and endpoint derivatives; max error `5.66e-8`).
const COS_QUARTER_BEZIER7: [f64; 8] = [
    1.0,
    1.0,
    0.941_251_113_448_406,
    0.823_762_722_202_095,
    0.654_746_940_823_061,
    0.448_797_864_983_409,
    0.224_399_475_256_414,
    0.0,
];

/// Extracted CCW polygon vertices, unit tangents, unit inward normals, and
/// miter vectors from a single-loop straight-segment extrude profile, in a
/// right-handed frame `(u, v, d)` with `(s_lo, s_hi)` along `d`.
struct PolygonExtrudeData {
    u: [f64; 3],
    v: [f64; 3],
    d: [f64; 3],
    origin: [f64; 3],
    s_lo: f64,
    s_hi: f64,
    do_lo: bool,
    do_hi: bool,
    pts: Vec<[f64; 2]>,
    tangents: Vec<[f64; 2]>,
    normals: Vec<[f64; 2]>,
    miters: Vec<[f64; 2]>,
}

fn prepare_polygon_extrude(
    shape: &ExtrudeShape,
    do_bottom: bool,
    do_top: bool,
) -> Option<PolygonExtrudeData> {
    if !shape.profile.holes.is_empty() || (!do_bottom && !do_top) {
        return None;
    }
    let segs = &shape.profile.outer.segments;
    if segs.len() < 3 {
        return None;
    }
    let mut pts = Vec::with_capacity(segs.len());
    for seg in segs {
        match seg {
            ProfileSegment::Line { start, .. } => pts.push(*start),
            ProfileSegment::Arc { .. } => return None,
        }
    }
    let area = polygon_signed_area(&pts);
    if !area.is_finite() || area.abs() <= 1.0e-9 {
        return None;
    }
    if area < 0.0 {
        pts.reverse();
    }
    let n = pts.len();
    let mut tangents = Vec::with_capacity(n);
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if !(len > 1.0e-9) {
            return None;
        }
        let t = [dx / len, dy / len];
        tangents.push(t);
        normals.push([-t[1], t[0]]);
    }
    let mut miters = Vec::with_capacity(n);
    for i in 0..n {
        let np = normals[(i + n - 1) % n];
        let nc = normals[i];
        let denom = 1.0 + np[0] * nc[0] + np[1] * nc[1];
        if denom <= 1.0e-6 {
            return None;
        }
        miters.push([(np[0] + nc[0]) / denom, (np[1] + nc[1]) / denom]);
    }
    let (u, v, mut d) = shape.frame();
    let (mut s_lo, mut s_hi) = shape.s_range();
    let (mut do_lo, mut do_hi) = (do_bottom, do_top);
    if dot3(cross3(u, v), d) < 0.0 {
        d = neg3(d);
        let new_lo = -s_hi;
        let new_hi = -s_lo;
        s_lo = new_lo;
        s_hi = new_hi;
        std::mem::swap(&mut do_lo, &mut do_hi);
    }
    if !(s_hi > s_lo) {
        return None;
    }
    Some(PolygonExtrudeData {
        u,
        v,
        d,
        origin: shape.at,
        s_lo,
        s_hi,
        do_lo,
        do_hi,
        pts,
        tangents,
        normals,
        miters,
    })
}

fn polygon_signed_area(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    let mut twice = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        twice += a[0] * b[1] - a[1] * b[0];
    }
    0.5 * twice
}

fn segments_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    (o1 > 0.0 && o2 < 0.0 || o1 < 0.0 && o2 > 0.0)
        && (o3 > 0.0 && o4 < 0.0 || o3 < 0.0 && o4 > 0.0)
}

/// Compute inward miter-offset polygon at distance `delta`, validating no
/// flipped edges, positive area, and no self-intersections.
fn validated_miter_offset(data: &PolygonExtrudeData, delta: f64) -> Option<Vec<[f64; 2]>> {
    let n = data.pts.len();
    let out: Vec<[f64; 2]> = data
        .pts
        .iter()
        .zip(&data.miters)
        .map(|(p, m)| [p[0] + delta * m[0], p[1] + delta * m[1]])
        .collect();
    for i in 0..n {
        let a = out[i];
        let b = out[(i + 1) % n];
        let t = data.tangents[i];
        let proj = (b[0] - a[0]) * t[0] + (b[1] - a[1]) * t[1];
        if !(proj > 1.0e-6) {
            return None;
        }
    }
    if !(polygon_signed_area(&out) > 1.0e-9) {
        return None;
    }
    for i in 0..n {
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if segments_intersect_2d(out[i], out[(i + 1) % n], out[j], out[(j + 1) % n]) {
                return None;
            }
        }
    }
    Some(out)
}

/// Build an exact closed B-rep solid for a 45-degree rim chamfer on a
/// single-loop straight-polygon extrude (`do_bottom`, `do_top`, or both).
/// Works for both convex and concave polygon corners.
pub(crate) fn build_polygon_rim_chamfer(
    shape: &ExtrudeShape,
    distance: f64,
    do_bottom: bool,
    do_top: bool,
    finish_id: &str,
) -> Option<BrepShape> {
    if !(distance.is_finite() && distance > 0.0) {
        return None;
    }
    let data = prepare_polygon_extrude(shape, do_bottom, do_top)?;
    let depth_needed = distance * (usize::from(data.do_lo) + usize::from(data.do_hi)) as f64;
    if !(data.s_hi - data.s_lo > depth_needed + 1.0e-9) {
        return None;
    }
    let offset = validated_miter_offset(&data, distance)?;
    let n = data.pts.len();
    let at = |xy: [f64; 2], s: f64| {
        add3(
            data.origin,
            add3(
                add3(scale3(data.u, xy[0]), scale3(data.v, xy[1])),
                scale3(data.d, s),
            ),
        )
    };
    let s_wall_lo = if data.do_lo {
        data.s_lo + distance
    } else {
        data.s_lo
    };
    let s_wall_hi = if data.do_hi {
        data.s_hi - distance
    } else {
        data.s_hi
    };

    let mut builder = Builder::new();
    let mut faces = Vec::new();
    let mut face_roles = Vec::new();

    let base_id = &shape.feature_id;
    let lo_cap_pts: &[[f64; 2]] = if data.do_lo { &offset } else { &data.pts };
    let hi_cap_pts: &[[f64; 2]] = if data.do_hi { &offset } else { &data.pts };

    // Bottom cap (normal -d, CW in (u, v)).
    let lo_plane = plane_surface(at(lo_cap_pts[0], data.s_lo), neg3(data.d), data.u)?;
    let mut lo_uses = Vec::with_capacity(n);
    for i in (0..n).rev() {
        let j = (i + 1) % n;
        let (edge, forward) = builder.line_between(at(lo_cap_pts[j], data.s_lo), at(lo_cap_pts[i], data.s_lo))?;
        lo_uses.push(builder.plane_use(edge, forward, &lo_plane));
    }
    faces.push(builder.face(SurfaceGeom::Plane(lo_plane), false, &[lo_uses])?);
    face_roles.push(vec![format!("{base_id}/start"), "bottom".to_owned()]);

    // Top cap (normal +d, CCW in (u, v)).
    let hi_plane = plane_surface(at(hi_cap_pts[0], data.s_hi), data.d, data.u)?;
    let mut hi_uses = Vec::with_capacity(n);
    for i in 0..n {
        let j = (i + 1) % n;
        let (edge, forward) = builder.line_between(at(hi_cap_pts[i], data.s_hi), at(hi_cap_pts[j], data.s_hi))?;
        hi_uses.push(builder.plane_use(edge, forward, &hi_plane));
    }
    faces.push(builder.face(SurfaceGeom::Plane(hi_plane), false, &[hi_uses])?);
    face_roles.push(vec![format!("{base_id}/end"), "top".to_owned()]);

    let mut add_ring = |lo_pts: &[[f64; 2]], s_a: f64, hi_pts: &[[f64; 2]], s_b: f64, role: String| -> Option<()> {
        for i in 0..n {
            let j = (i + 1) % n;
            let corners = [at(lo_pts[i], s_a), at(lo_pts[j], s_a), at(hi_pts[j], s_b), at(hi_pts[i], s_b)];
            let face = planar_polygon_face(&mut builder, &corners)??;
            faces.push(face);
            face_roles.push(vec![role.clone()]);
        }
        Some(())
    };

    // Vertical walls.
    add_ring(&data.pts, s_wall_lo, &data.pts, s_wall_hi, format!("{base_id}/side"))?;
    // Bevel bands.
    if data.do_lo {
        add_ring(&offset, data.s_lo, &data.pts, s_wall_lo, format!("{finish_id}/surface"))?;
    }
    if data.do_hi {
        add_ring(&data.pts, s_wall_hi, &offset, data.s_hi, format!("{finish_id}/surface"))?;
    }

    let (topology, root) = builder.finish(&faces)?;
    let mut roles = BTreeMap::new();
    for (face, r) in faces.iter().zip(face_roles) {
        roles.insert(face.id(), r);
    }
    BrepShape::new(finish_id, topology, root, roles).ok()
}

/// Build a degree-7 Bezier pcurve `(u, v) = (s * pi/2, v_base + v_cos * cos(s * pi/2))`
/// for a miter ellipse on a fillet quarter-cylinder.
fn miter_ellipse_pcurve(v_base: f64, v_cos: f64) -> ParameterCurve {
    let control_points: Vec<Point2> = COS_QUARTER_BEZIER7
        .iter()
        .enumerate()
        .map(|(k, &c)| {
            let u = (k as f64 / 7.0) * FRAC_PI_2;
            Point2::new(u, v_base + v_cos * c)
        })
        .collect();
    ParameterCurve::Bezier { control_points }
}

/// Build an exact closed B-rep solid for a mitered quarter-cylinder rim fillet
/// on a single-loop straight-polygon extrude (`do_bottom`, `do_top`, or both).
/// Adjacent fillet cylinders intersect in exact planar ellipses along vertex
/// miter planes, supporting both convex and concave polygon corners.
pub(crate) fn build_polygon_rim_fillet(
    shape: &ExtrudeShape,
    radius: f64,
    do_bottom: bool,
    do_top: bool,
    finish_id: &str,
) -> Option<BrepShape> {
    if !(radius.is_finite() && radius > 0.0) {
        return None;
    }
    let data = prepare_polygon_extrude(shape, do_bottom, do_top)?;
    let depth_needed = radius * (usize::from(data.do_lo) + usize::from(data.do_hi)) as f64;
    if !(data.s_hi - data.s_lo > depth_needed + 1.0e-9) {
        return None;
    }
    let offset = validated_miter_offset(&data, radius)?;
    let n = data.pts.len();
    let at = |xy: [f64; 2], s: f64| {
        add3(
            data.origin,
            add3(
                add3(scale3(data.u, xy[0]), scale3(data.v, xy[1])),
                scale3(data.d, s),
            ),
        )
    };
    let dir3 = |xy: [f64; 2]| add3(scale3(data.u, xy[0]), scale3(data.v, xy[1]));

    let s_wall_lo = if data.do_lo {
        data.s_lo + radius
    } else {
        data.s_lo
    };
    let s_wall_hi = if data.do_hi {
        data.s_hi - radius
    } else {
        data.s_hi
    };

    let mut builder = Builder::new();
    let mut faces = Vec::new();
    let mut face_roles = Vec::new();
    let base_id = &shape.feature_id;

    let lo_cap_pts: &[[f64; 2]] = if data.do_lo { &offset } else { &data.pts };
    let hi_cap_pts: &[[f64; 2]] = if data.do_hi { &offset } else { &data.pts };

    // Pre-create ring edges so every face shares exact edge instances.
    let mut lo_cap_edges = Vec::with_capacity(n);
    let mut hi_cap_edges = Vec::with_capacity(n);
    let mut wall_lo_edges = Vec::with_capacity(n);
    let mut wall_hi_edges = Vec::with_capacity(n);
    let mut vert_edges = Vec::with_capacity(n);
    for i in 0..n {
        let j = (i + 1) % n;
        lo_cap_edges.push(builder.segment(at(lo_cap_pts[i], data.s_lo), at(lo_cap_pts[j], data.s_lo))?);
        hi_cap_edges.push(builder.segment(at(hi_cap_pts[i], data.s_hi), at(hi_cap_pts[j], data.s_hi))?);
        wall_lo_edges.push(if data.do_lo {
            builder.segment(at(data.pts[i], s_wall_lo), at(data.pts[j], s_wall_lo))?
        } else {
            lo_cap_edges[i]
        });
        wall_hi_edges.push(if data.do_hi {
            builder.segment(at(data.pts[i], s_wall_hi), at(data.pts[j], s_wall_hi))?
        } else {
            hi_cap_edges[i]
        });
        vert_edges.push(builder.segment(at(data.pts[i], s_wall_lo), at(data.pts[i], s_wall_hi))?);
    }

    // Bottom cap (normal -d).
    let lo_plane = plane_surface(at(lo_cap_pts[0], data.s_lo), neg3(data.d), data.u)?;
    let lo_uses: Vec<Use> = (0..n)
        .rev()
        .map(|i| builder.plane_use(lo_cap_edges[i], false, &lo_plane))
        .collect();
    faces.push(builder.face(SurfaceGeom::Plane(lo_plane), false, &[lo_uses])?);
    face_roles.push(vec![format!("{base_id}/start"), "bottom".to_owned()]);

    // Top cap (normal +d).
    let hi_plane = plane_surface(at(hi_cap_pts[0], data.s_hi), data.d, data.u)?;
    let hi_uses: Vec<Use> = (0..n)
        .map(|i| builder.plane_use(hi_cap_edges[i], true, &hi_plane))
        .collect();
    faces.push(builder.face(SurfaceGeom::Plane(hi_plane), false, &[hi_uses])?);
    face_roles.push(vec![format!("{base_id}/end"), "top".to_owned()]);

    // Vertical walls (outward normal -n_i).
    for i in 0..n {
        let j = (i + 1) % n;
        let wall_plane = plane_surface(at(data.pts[i], s_wall_lo), neg3(dir3(data.normals[i])), dir3(data.tangents[i]))?;
        let uses = vec![
            builder.plane_use(wall_lo_edges[i], true, &wall_plane),
            builder.plane_use(vert_edges[j], true, &wall_plane),
            builder.plane_use(wall_hi_edges[i], false, &wall_plane),
            builder.plane_use(vert_edges[i], false, &wall_plane),
        ];
        faces.push(builder.face(SurfaceGeom::Plane(wall_plane), false, &[uses])?);
        face_roles.push(vec![format!("{base_id}/side")]);
    }

    // Bottom rim quarter-cylinders with exact miter ellipse seams.
    if data.do_lo {
        let mut ellipses = Vec::with_capacity(n);
        for i in 0..n {
            let m = data.miters[i];
            let m_len = (m[0] * m[0] + m[1] * m[1]).sqrt();
            let m_unit = dir3([m[0] / m_len, m[1] / m_len]);
            let x_axis = neg3(m_unit);
            let y_axis = neg3(data.d);
            let ell_normal = cross3(x_axis, y_axis);
            let center = at(offset[i], s_wall_lo);
            let ell = Ellipse::with_x_axis(p3(center), d3(ell_normal)?, d3(x_axis)?, radius * m_len, radius)?;
            ellipses.push(builder.edge(CurveGeom::Ellipse(ell), (0.0, FRAC_PI_2))?);
        }
        for i in 0..n {
            let j = (i + 1) % n;
            let t = data.tangents[i];
            let t3 = dir3(t);
            let out_n = neg3(dir3(data.normals[i]));
            let a_i = at(offset[i], s_wall_lo);
            let cyl = Cylinder::with_x_axis(p3(a_i), d3(t3)?, d3(out_n)?, radius)?;
            let dq = [offset[j][0] - offset[i][0], offset[j][1] - offset[i][1]];
            let cap_len = dq[0] * t[0] + dq[1] * t[1];
            let dp = [data.pts[j][0] - data.pts[i][0], data.pts[j][1] - data.pts[i][1]];
            let wall_len = dp[0] * t[0] + dp[1] * t[1];
            let mi_dot_t = data.miters[i][0] * t[0] + data.miters[i][1] * t[1];
            let mj_dot_t = data.miters[j][0] * t[0] + data.miters[j][1] * t[1];
            let v_wall_i = -radius * mi_dot_t;
            let v_wall_j = v_wall_i + wall_len;
            let uses = vec![
                Use {
                    edge: ellipses[i],
                    forward: true,
                    pcurve: Some(miter_ellipse_pcurve(0.0, v_wall_i)),
                },
                Use::with(lo_cap_edges[i], true, [FRAC_PI_2, 0.0], [FRAC_PI_2, cap_len]),
                Use {
                    edge: ellipses[j],
                    forward: false,
                    pcurve: Some(miter_ellipse_pcurve(cap_len, -radius * mj_dot_t)),
                },
                Use::with(wall_lo_edges[i], false, [0.0, v_wall_i], [0.0, v_wall_j]),
            ];
            faces.push(builder.face(SurfaceGeom::Cylinder(cyl), false, &[uses])?);
            face_roles.push(vec![format!("{finish_id}/surface")]);
        }
    }

    // Top rim quarter-cylinders with exact miter ellipse seams.
    if data.do_hi {
        let mut ellipses = Vec::with_capacity(n);
        for i in 0..n {
            let m = data.miters[i];
            let m_len = (m[0] * m[0] + m[1] * m[1]).sqrt();
            let m_unit = dir3([m[0] / m_len, m[1] / m_len]);
            let x_axis = neg3(m_unit);
            let y_axis = data.d;
            let ell_normal = cross3(x_axis, y_axis);
            let center = at(offset[i], s_wall_hi);
            let ell = Ellipse::with_x_axis(p3(center), d3(ell_normal)?, d3(x_axis)?, radius * m_len, radius)?;
            ellipses.push(builder.edge(CurveGeom::Ellipse(ell), (0.0, FRAC_PI_2))?);
        }
        for i in 0..n {
            let j = (i + 1) % n;
            let t = data.tangents[i];
            let neg_t3 = neg3(dir3(t));
            let out_n = neg3(dir3(data.normals[i]));
            let a_j = at(offset[j], s_wall_hi);
            let cyl = Cylinder::with_x_axis(p3(a_j), d3(neg_t3)?, d3(out_n)?, radius)?;
            let dq = [offset[j][0] - offset[i][0], offset[j][1] - offset[i][1]];
            let cap_len = dq[0] * t[0] + dq[1] * t[1];
            let dp = [data.pts[j][0] - data.pts[i][0], data.pts[j][1] - data.pts[i][1]];
            let wall_len = dp[0] * t[0] + dp[1] * t[1];
            let mi_dot_t = data.miters[i][0] * t[0] + data.miters[i][1] * t[1];
            let mj_dot_t = data.miters[j][0] * t[0] + data.miters[j][1] * t[1];
            let v_wall_j = radius * mj_dot_t;
            let v_wall_i = v_wall_j + wall_len;
            let uses = vec![
                Use {
                    edge: ellipses[j],
                    forward: true,
                    pcurve: Some(miter_ellipse_pcurve(0.0, v_wall_j)),
                },
                Use::with(hi_cap_edges[i], false, [FRAC_PI_2, cap_len], [FRAC_PI_2, 0.0]),
                Use {
                    edge: ellipses[i],
                    forward: false,
                    pcurve: Some(miter_ellipse_pcurve(cap_len, radius * mi_dot_t)),
                },
                Use::with(wall_hi_edges[i], true, [0.0, v_wall_i], [0.0, v_wall_j]),
            ];
            faces.push(builder.face(SurfaceGeom::Cylinder(cyl), false, &[uses])?);
            face_roles.push(vec![format!("{finish_id}/surface")]);
        }
    }

    let (topology, root) = builder.finish(&faces)?;
    let mut roles = BTreeMap::new();
    for (face, r) in faces.iter().zip(face_roles) {
        roles.insert(face.id(), r);
    }
    BrepShape::new(finish_id, topology, root, roles).ok()
}

fn build_extrude(shape: &ExtrudeShape) -> Option<(Topology, KShape)> {
    if shape.profile.loops().any(|(l, _)| l.curve().is_some()) {
        return None;
    }
    let (u, v, d) = shape.frame();
    let (s0, s1) = shape.s_range();
    let height = shape.height;
    if !(height > 0.0) {
        return None;
    }
    let a = cross3(u, v);
    // +1 when the profile frame is right-handed with the extrusion direction.
    let handed: f64 = if dot3(a, d) > 0.0 { 1.0 } else { -1.0 };
    let up = handed > 0.0;
    let at = |uv: [f64; 2], s: f64| shape.map_point(uv, s);

    struct SegmentEdges {
        bottom: usize,
        top: usize,
        /// Whether travelling the profile segment follows the edge direction.
        follows: bool,
        /// Vertical edge at the segment's start and end vertex.
        vertical_start: usize,
        vertical_end: usize,
        lower_angle: f64,
        upper_angle: f64,
        /// True if the vertical at `lower_angle` is the segment's start.
        lower_is_start: bool,
    }

    let mut builder = Builder::new();
    let mut loops_edges: Vec<(Vec<SegmentEdges>, bool)> = Vec::new();
    // Bottom/top edges first (bottom ring then top ring), then verticals.
    let mut bottoms: Vec<Vec<(usize, bool, f64, f64)>> = Vec::new();
    let mut tops: Vec<Vec<usize>> = Vec::new();
    for (profile_loop, _) in shape.profile.loops() {
        let mut loop_bottoms = Vec::new();
        for segment in &profile_loop.segments {
            let entry = match segment {
                ProfileSegment::Line { start, end } => {
                    let edge = builder.segment(at(*start, s0), at(*end, s0))?;
                    (edge, true, 0.0, 0.0)
                }
                ProfileSegment::Arc {
                    center,
                    radius,
                    start_angle,
                    sweep,
                    ..
                } => {
                    let circle =
                        Circle::with_x_axis(p3(at(*center, s0)), d3(a)?, d3(u)?, *radius)?;
                    let (lo, hi) = if *sweep > 0.0 {
                        (*start_angle, *start_angle + *sweep)
                    } else {
                        (*start_angle + *sweep, *start_angle)
                    };
                    let edge = builder.edge(CurveGeom::Circle(circle), (lo, hi))?;
                    (edge, *sweep > 0.0, lo, hi)
                }
            };
            loop_bottoms.push(entry);
        }
        bottoms.push(loop_bottoms);
    }
    for (index, (profile_loop, _)) in shape.profile.loops().enumerate() {
        let mut loop_tops = Vec::new();
        for (k, segment) in profile_loop.segments.iter().enumerate() {
            let edge = match segment {
                ProfileSegment::Line { start, end } => {
                    builder.segment(at(*start, s1), at(*end, s1))?
                }
                ProfileSegment::Arc { center, radius, .. } => {
                    let circle =
                        Circle::with_x_axis(p3(at(*center, s1)), d3(a)?, d3(u)?, *radius)?;
                    let (_, _, lo, hi) = bottoms[index][k];
                    builder.edge(CurveGeom::Circle(circle), (lo, hi))?
                }
            };
            loop_tops.push(edge);
        }
        tops.push(loop_tops);
    }
    let mut verticals: Vec<Vec<usize>> = Vec::new();
    for (profile_loop, _) in shape.profile.loops() {
        let mut loop_verticals = Vec::new();
        for segment in &profile_loop.segments {
            let start = segment.start();
            loop_verticals.push(builder.segment(at(start, s0), at(start, s1))?);
        }
        verticals.push(loop_verticals);
    }
    for (index, (profile_loop, is_hole)) in shape.profile.loops().enumerate() {
        let count = profile_loop.segments.len();
        let mut segments = Vec::with_capacity(count);
        for (k, segment) in profile_loop.segments.iter().enumerate() {
            let (bottom, follows, lo, hi) = bottoms[index][k];
            let lower_is_start = match segment {
                ProfileSegment::Arc { sweep, .. } => *sweep > 0.0,
                ProfileSegment::Line { .. } => true,
            };
            segments.push(SegmentEdges {
                bottom,
                top: tops[index][k],
                follows,
                vertical_start: verticals[index][k],
                vertical_end: verticals[index][(k + 1) % count],
                lower_angle: lo,
                upper_angle: hi,
                lower_is_start,
            });
        }
        loops_edges.push((segments, is_hole));
    }

    // Caps. Index 0 faces -d at s0, index 1 faces +d at s1.
    let mut faces = Vec::new();
    for (cap_top, s) in [(false, s0), (true, s1)] {
        let outward = if cap_top { d } else { neg3(d) };
        let plane = plane_surface(at([0.0, 0.0], s), outward, u)?;
        let along_profile = dot3(outward, a) > 0.0;
        let mut loops = Vec::new();
        for (segments, _) in &loops_edges {
            let mut uses = Vec::with_capacity(segments.len());
            let ordered: Vec<&SegmentEdges> = if along_profile {
                segments.iter().collect()
            } else {
                segments.iter().rev().collect()
            };
            for segment in ordered {
                let edge = if cap_top { segment.top } else { segment.bottom };
                let forward = if along_profile {
                    segment.follows
                } else {
                    !segment.follows
                };
                uses.push(builder.plane_use(edge, forward, &plane));
            }
            loops.push(uses);
        }
        faces.push(builder.face(SurfaceGeom::Plane(plane), false, &loops)?);
    }

    // Side faces: outer loop segments then hole segments.
    for (index, (profile_loop, _)) in shape.profile.loops().enumerate() {
        let segments = &loops_edges[index].0;
        for (k, segment) in profile_loop.segments.iter().enumerate() {
            let edges = &segments[k];
            match segment {
                ProfileSegment::Line { start, end } => {
                    let dx = end[0] - start[0];
                    let dy = end[1] - start[1];
                    let outward = add3(scale3(u, dy), scale3(v, -dx));
                    let tangent = add3(scale3(u, dx), scale3(v, dy));
                    let plane = plane_surface(at(*start, s0), outward, tangent)?;
                    let uses = if up {
                        vec![
                            builder.plane_use(edges.bottom, true, &plane),
                            builder.plane_use(edges.vertical_end, true, &plane),
                            builder.plane_use(edges.top, false, &plane),
                            builder.plane_use(edges.vertical_start, false, &plane),
                        ]
                    } else {
                        vec![
                            builder.plane_use(edges.vertical_start, true, &plane),
                            builder.plane_use(edges.top, true, &plane),
                            builder.plane_use(edges.vertical_end, false, &plane),
                            builder.plane_use(edges.bottom, false, &plane),
                        ]
                    };
                    faces.push(builder.face(SurfaceGeom::Plane(plane), false, &[uses])?);
                }
                ProfileSegment::Arc {
                    center,
                    radius,
                    sweep,
                    ..
                } => {
                    let s_low = if up { s0 } else { s1 };
                    let origin = at(*center, s_low);
                    let radial = add3(
                        scale3(u, edges.lower_angle.cos()),
                        scale3(v, edges.lower_angle.sin()),
                    );
                    let cylinder =
                        Cylinder::with_x_axis(p3(origin), d3(a)?, d3(radial)?, *radius)?;
                    let span = edges.upper_angle - edges.lower_angle;
                    let (low_edge, high_edge) = if up {
                        (edges.bottom, edges.top)
                    } else {
                        (edges.top, edges.bottom)
                    };
                    let (left, right) = if edges.lower_is_start {
                        (edges.vertical_start, edges.vertical_end)
                    } else {
                        (edges.vertical_end, edges.vertical_start)
                    };
                    // Verticals run s0 -> s1; they go "up" in the surface's
                    // axial coordinate exactly when the frame is right-handed.
                    let vertical_pcurve = |at_u: f64| {
                        if up {
                            ([at_u, 0.0], [at_u, height])
                        } else {
                            ([at_u, height], [at_u, 0.0])
                        }
                    };
                    let (right_start, right_end) = vertical_pcurve(span);
                    let (left_start, left_end) = vertical_pcurve(0.0);
                    let reversed = *sweep < 0.0;
                    let mut uses = vec![
                        Use::with(low_edge, true, [0.0, 0.0], [span, 0.0]),
                        Use::with(right, up, right_start, right_end),
                        Use::with(high_edge, false, [0.0, height], [span, height]),
                        Use::with(left, !up, left_start, left_end),
                    ];
                    if reversed {
                        uses.reverse();
                        for u in &mut uses {
                            u.forward = !u.forward;
                        }
                    }
                    // The cylinder's natural normal points away from its
                    // axis; the material lies inside only for CCW arcs.
                    faces.push(builder.face(
                        SurfaceGeom::Cylinder(cylinder),
                        reversed,
                        &[uses],
                    )?);
                }
            }
        }
    }
    builder.finish(&faces)
}

/// Solid between two planar sections at heights `s_lo < s_hi` along `d`,
/// where `(u, v, d)` is a right-handed orthonormal frame and every section
/// point is `u * x + v * y + d * s`.
///
/// Each entry of `loops` is one boundary loop as its section at `s_lo` and at
/// `s_hi`; the first is the outer loop (counter-clockwise), the rest are holes
/// (clockwise), so the material always lies left of travel. The two sections
/// of a loop must match segment for segment: lines become planar bands, and
/// arcs with the same centre and angles become cylinder bands (equal radii)
/// or cone bands, so offset loops give exact tapered walls.
pub(crate) fn build_ring_prism(
    frame: ([f64; 3], [f64; 3], [f64; 3]),
    s_lo: f64,
    s_hi: f64,
    loops: &[(crate::profile::ProfileLoop, crate::profile::ProfileLoop)],
    feature_id: &str,
) -> Option<BrepShape> {
    let (u, v, d) = frame;
    if !(s_hi > s_lo) || loops.is_empty() {
        return None;
    }
    let at = |uv: [f64; 2], s: f64| add3(add3(scale3(u, uv[0]), scale3(v, uv[1])), scale3(d, s));

    /// One ring edge: builder edge, whether travel follows it, angle range.
    #[derive(Clone, Copy)]
    struct RingEdge {
        edge: usize,
        follows: bool,
        lo: f64,
        hi: f64,
    }

    let mut builder = Builder::new();
    let mut rings: Vec<[Vec<RingEdge>; 2]> = Vec::with_capacity(loops.len());
    for (low, high) in loops {
        if low.segments.len() != high.segments.len() || low.segments.is_empty() {
            return None;
        }
        let mut pair: [Vec<RingEdge>; 2] = [Vec::new(), Vec::new()];
        for (level, (section, s)) in [(low, s_lo), (high, s_hi)].into_iter().enumerate() {
            for segment in &section.segments {
                let entry = match segment {
                    ProfileSegment::Line { start, end } => RingEdge {
                        edge: builder.segment(at(*start, s), at(*end, s))?,
                        follows: true,
                        lo: 0.0,
                        hi: 0.0,
                    },
                    ProfileSegment::Arc {
                        center,
                        radius,
                        start_angle,
                        sweep,
                        ..
                    } => {
                        let circle = Circle::with_x_axis(p3(at(*center, s)), d3(d)?, d3(u)?, *radius)?;
                        let (lo, hi) = if *sweep > 0.0 {
                            (*start_angle, *start_angle + *sweep)
                        } else {
                            (*start_angle + *sweep, *start_angle)
                        };
                        RingEdge {
                            edge: builder.edge(CurveGeom::Circle(circle), (lo, hi))?,
                            follows: *sweep > 0.0,
                            lo,
                            hi,
                        }
                    }
                };
                pair[level].push(entry);
            }
        }
        rings.push(pair);
    }
    // Connector edges from each low-section vertex up to its high twin.
    let mut connectors: Vec<Vec<usize>> = Vec::with_capacity(loops.len());
    for (low, high) in loops {
        let mut loop_connectors = Vec::with_capacity(low.segments.len());
        for (a, b) in low.segments.iter().zip(&high.segments) {
            loop_connectors.push(builder.segment(at(a.start(), s_lo), at(b.start(), s_hi))?);
        }
        connectors.push(loop_connectors);
    }

    let mut faces = Vec::new();
    for (cap_top, s) in [(false, s_lo), (true, s_hi)] {
        let outward = if cap_top { d } else { neg3(d) };
        let plane = plane_surface(at([0.0, 0.0], s), outward, u)?;
        let mut cap_loops = Vec::with_capacity(rings.len());
        for pair in &rings {
            let ring = &pair[usize::from(cap_top)];
            let uses: Vec<Use> = if cap_top {
                ring.iter()
                    .map(|entry| builder.plane_use(entry.edge, entry.follows, &plane))
                    .collect()
            } else {
                ring.iter()
                    .rev()
                    .map(|entry| builder.plane_use(entry.edge, !entry.follows, &plane))
                    .collect()
            };
            cap_loops.push(uses);
        }
        faces.push(builder.face(SurfaceGeom::Plane(plane), false, &cap_loops)?);
    }

    for (index, (low, high)) in loops.iter().enumerate() {
        let count = low.segments.len();
        for k in 0..count {
            match (&low.segments[k], &high.segments[k]) {
                (ProfileSegment::Line { start: a0, end: a1 }, ProfileSegment::Line { start: b0, end: b1 }) => {
                    let corners = [at(*a0, s_lo), at(*a1, s_lo), at(*b1, s_hi), at(*b0, s_hi)];
                    if let Some(face) = planar_polygon_face(&mut builder, &corners)? {
                        faces.push(face);
                    }
                }
                (
                    ProfileSegment::Arc {
                        center,
                        radius: r_lo,
                        sweep,
                        ..
                    },
                    ProfileSegment::Arc { radius: r_hi, .. },
                ) => {
                    let low_edge = rings[index][0][k];
                    let high_edge = rings[index][1][k];
                    let (lo, hi) = (low_edge.lo, low_edge.hi);
                    if (high_edge.lo - lo).abs() > 1.0e-12 || (high_edge.hi - hi).abs() > 1.0e-12 {
                        return None;
                    }
                    let span = hi - lo;
                    let radial = |angle: f64| add3(scale3(u, angle.cos()), scale3(v, angle.sin()));
                    // Surface and the (U, V) of an angle and a height on it.
                    let slope = (r_hi - r_lo) / (s_hi - s_lo);
                    let (surface, u_of, v_lo, v_hi): (SurfaceGeom, Box<dyn Fn(f64) -> f64>, f64, f64) =
                        if slope.abs() <= 1.0e-12 {
                            let cylinder = Cylinder::with_x_axis(
                                p3(at(*center, s_lo)),
                                d3(d)?,
                                d3(radial(lo))?,
                                *r_lo,
                            )?;
                            (SurfaceGeom::Cylinder(cylinder), Box::new(move |a| a - lo), 0.0, s_hi - s_lo)
                        } else if slope > 0.0 {
                            let apex = at(*center, s_lo - r_lo / slope);
                            let cone =
                                Cone::with_x_axis(p3(apex), d3(d)?, d3(radial(lo))?, slope.atan())?;
                            (SurfaceGeom::Cone(cone), Box::new(move |a| a - lo), r_lo / slope, r_hi / slope)
                        } else {
                            let steep = -slope;
                            let apex = at(*center, s_lo + r_lo / steep);
                            let cone =
                                Cone::with_x_axis(p3(apex), d3(neg3(d))?, d3(radial(hi))?, steep.atan())?;
                            (SurfaceGeom::Cone(cone), Box::new(move |a| hi - a), r_lo / steep, r_hi / steep)
                        };
                    let (u_lo, u_hi) = (u_of(lo), u_of(hi));
                    // Connector at the low end of the angle range, then the high end.
                    let (left, right) = if *sweep > 0.0 {
                        (connectors[index][k], connectors[index][(k + 1) % count])
                    } else {
                        (connectors[index][(k + 1) % count], connectors[index][k])
                    };
                    let mut uses = vec![
                        Use::with(low_edge.edge, true, [u_lo, v_lo], [u_hi, v_lo]),
                        Use::with(right, true, [u_hi, v_lo], [u_hi, v_hi]),
                        Use::with(high_edge.edge, false, [u_lo, v_hi], [u_hi, v_hi]),
                        Use::with(left, false, [u_lo, v_lo], [u_lo, v_hi]),
                    ];
                    let reversed = *sweep < 0.0;
                    if reversed {
                        uses.reverse();
                        for entry in &mut uses {
                            entry.forward = !entry.forward;
                        }
                    }
                    let _ = span;
                    faces.push(builder.face(surface, reversed, &[uses])?);
                }
                _ => return None,
            }
        }
    }
    let (topology, root) = builder.finish(&faces)?;
    BrepShape::new(feature_id, topology, root, BTreeMap::new()).ok()
}

/// Largest distance a band quad's fourth corner may sit off the plane of the
/// other three for the quad to stay one planar face.
const LOFT_PLANAR_TOLERANCE: f64 = 1.0e-9;

/// Largest twist (fourth-corner distance off the plane of the other three)
/// of one strip of a bilinear loft patch before the span is subdivided.
const LOFT_TWIST_TOLERANCE: f64 = 1.0e-3;

/// Which persistent role a section-loft facet carries.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoftFacet {
    Start,
    End,
    /// Side band index, as in the source loft's face order (`2 + band`).
    Side(usize),
}

/// Planar polygon face whose loop runs counter-clockwise about its outward
/// normal. Consecutive coincident corners are merged; fewer than three
/// distinct corners means the facet is degenerate and is skipped.
fn planar_polygon_face(builder: &mut Builder, corners: &[[f64; 3]]) -> Option<Option<KShape>> {
    let mut points: Vec<[f64; 3]> = Vec::with_capacity(corners.len());
    for corner in corners {
        let duplicate = points
            .last()
            .is_some_and(|last| p3(*last).distance(p3(*corner)) <= VERTEX_TOLERANCE);
        if !duplicate {
            points.push(*corner);
        }
    }
    while points.len() > 1
        && p3(points[0]).distance(p3(*points.last()?)) <= VERTEX_TOLERANCE
    {
        points.pop();
    }
    if points.len() < 3 {
        return Some(None);
    }
    // Newell normal: robust for non-convex planar polygons.
    let mut normal = [0.0; 3];
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
        normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
        normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let length = dot3(normal, normal).sqrt();
    if length <= 1.0e-18 {
        return None;
    }
    let normal = scale3(normal, 1.0 / length);
    let edge = [
        points[1][0] - points[0][0],
        points[1][1] - points[0][1],
        points[1][2] - points[0][2],
    ];
    let x_hint = add3(edge, scale3(normal, -dot3(edge, normal)));
    let plane = plane_surface(points[0], normal, x_hint)?;
    let mut uses = Vec::with_capacity(points.len());
    for index in 0..points.len() {
        let (edge, forward) =
            builder.line_between(points[index], points[(index + 1) % points.len()])?;
        uses.push(builder.plane_use(edge, forward, &plane));
    }
    Some(Some(builder.face(SurfaceGeom::Plane(plane), false, &[uses])?))
}

/// Indices of the ring points that are corners: a point strictly inside a
/// straight run (on the line through its two neighbours) adds no geometry.
/// Section lofts resample every profile edge at the union of all sections'
/// breakpoints, so most points of a polygon ring are such interior points.
/// Index 0 is always kept, so every ring's strip starts at the same column.
fn loft_ring_corners(ring: &[[f64; 3]]) -> Vec<usize> {
    let count = ring.len();
    (0..count)
        .filter(|&index| {
            if index == 0 {
                return true;
            }
            let (prev, point, next) =
                (ring[index - 1], ring[index], ring[(index + 1) % count]);
            let chord = [next[0] - prev[0], next[1] - prev[1], next[2] - prev[2]];
            let offset = [point[0] - prev[0], point[1] - prev[1], point[2] - prev[2]];
            let length = dot3(chord, chord).sqrt();
            if length <= VERTEX_TOLERANCE {
                return true;
            }
            let along = dot3(offset, chord) / length;
            let off_line = dot3(cross3(offset, chord), cross3(offset, chord)).sqrt() / length;
            // Interior only: a point past either neighbour is a fold, a corner.
            off_line > LOFT_PLANAR_TOLERANCE || along <= 0.0 || along >= length
        })
        .collect()
}

/// The fourth corner's distance from the plane of the first three.
fn quad_off_plane(quad: &[[f64; 3]; 4]) -> f64 {
    let edge = |a: [f64; 3], b: [f64; 3]| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let normal = cross3(edge(quad[0], quad[1]), edge(quad[0], quad[2]));
    let length = dot3(normal, normal).sqrt();
    if length <= 1.0e-18 {
        return f64::INFINITY;
    }
    dot3(edge(quad[0], quad[3]), normal).abs() / length
}

/// Largest distance a loft corner is moved onto a surface of the solid it
/// is combined with. Authored coordinates carry about 1e-6 mm of rounding;
/// left alone, a corner meant to lie on a cylinder sits just off it and the
/// boolean leaves nanometre strips that cannot be stitched.
const LOFT_HEAL_TOLERANCE: f64 = 1.0e-5;

/// Analytic surfaces of every face under `shape`, each with the placement
/// that maps its local frame into the shape's frame.
fn placed_analytic_surfaces(
    topology: &Topology,
    shape: KShape,
    placement: Transform3,
    out: &mut Vec<(Transform3, SurfaceGeom)>,
) {
    use cadpad_kernel::topology::ShapeKind;
    let placement = placement.compose(shape.placement());
    let children = match topology.kind(shape.id()) {
        Some(ShapeKind::Face) => {
            if let Some(
                geom @ (SurfaceGeom::Plane(_)
                | SurfaceGeom::Cylinder(_)
                | SurfaceGeom::Cone(_)
                | SurfaceGeom::Sphere(_)
                | SurfaceGeom::Torus(_)),
            ) = cadpad_kernel::geom::face_surface_geom(topology, shape)
            {
                out.push((placement, geom));
            }
            return;
        }
        Some(ShapeKind::Solid) => topology.solid_shells(shape),
        Some(ShapeKind::Shell) => topology.shell_faces(shape),
        Some(ShapeKind::Compound) => topology.compound_children(shape),
        _ => None,
    };
    for child in children.into_iter().flatten() {
        placed_analytic_surfaces(topology, *child, placement, out);
    }
}

/// `cylinder.eval`, with sine and cosine as separate calls. Compilers may join
/// the two into one that rounds differently in the last digit on macOS. Healed
/// corners feed geometry fingerprints, so they must not depend on inlining.
fn pinned_cylinder_point(cylinder: &cadpad_kernel::surfaces::Cylinder, u: f64, v: f64) -> Point3 {
    #[inline(never)]
    fn sine(angle: f64) -> f64 {
        angle.sin()
    }
    #[inline(never)]
    fn cosine(angle: f64) -> f64 {
        angle.cos()
    }
    let (sin, cos) = (sine(u), cosine(u));
    cylinder.origin
        + (cylinder.x_axis.as_vector() * cos + cylinder.y_axis() * sin) * cylinder.radius
        + cylinder.axis.as_vector() * v
}

/// A copy of a polygon-section loft whose ring corners within
/// [`LOFT_HEAL_TOLERANCE`] of an analytic surface of `target` lie exactly on
/// it. Samples between corners are re-interpolated along their straight
/// edges, so they stay collinear. `None` when nothing moves.
pub(crate) fn heal_loft_against(
    loft: &crate::sweep_loft::LoftShape,
    target: &BrepShape,
) -> Option<crate::sweep_loft::LoftShape> {
    let general = loft.general()?;
    let mut surfaces = Vec::new();
    placed_analytic_surfaces(&target.topology, target.root, Transform3::IDENTITY, &mut surfaces);
    let surfaces = surfaces
        .into_iter()
        .map(|(placement, surface)| (placement, placement.inverse(), surface))
        .collect::<Vec<_>>();
    let snap = |point: [f64; 3]| -> Option<[f64; 3]> {
        let mut current = p3(point);
        let mut moved = false;
        // Two passes settle a corner on the meeting line of two surfaces,
        // such as a cylinder and the plane of its rim.
        for _ in 0..2 {
            for (placement, inverse, surface) in &surfaces {
                let local = inverse.transform_point(current);
                // Most faces are planes far from the corner; their distance
                // rules them out without finding the foot.
                if let SurfaceGeom::Plane(plane) = surface
                    && (local - plane.origin).dot(plane.normal.as_vector()).abs()
                        > 2.0 * LOFT_HEAL_TOLERANCE
                {
                    continue;
                }
                let Some((u, v)) = surface.inverse(local) else {
                    continue;
                };
                let foot = placement.transform_point(match surface {
                    SurfaceGeom::Cylinder(cylinder) => pinned_cylinder_point(cylinder, u, v),
                    _ => surface.eval(u, v),
                });
                let distance = foot.distance(current);
                if distance > 0.0 && distance <= LOFT_HEAL_TOLERANCE {
                    current = foot;
                    moved = true;
                }
            }
        }
        moved.then_some([current.x, current.y, current.z])
    };
    let mut changed = false;
    let rings: Vec<Vec<[f64; 3]>> = general
        .rings
        .iter()
        .map(|ring| {
            let corners = loft_ring_corners(ring);
            let mut healed = ring.clone();
            for &corner in &corners {
                if let Some(point) = snap(ring[corner]) {
                    healed[corner] = point;
                    changed = true;
                }
            }
            for (i, &start) in corners.iter().enumerate() {
                let end = corners.get(i + 1).copied().unwrap_or(ring.len());
                let (a, b) = (ring[start], ring[end % ring.len()]);
                let (na, nb) = (healed[start], healed[end % ring.len()]);
                let span = p3(a).distance(p3(b));
                for k in start + 1..end {
                    let t = if span > 0.0 { p3(a).distance(p3(ring[k])) / span } else { 0.0 };
                    healed[k] = add3(na, scale3([nb[0] - na[0], nb[1] - na[1], nb[2] - na[2]], t));
                }
            }
            healed
        })
        .collect();
    if !changed {
        return None;
    }
    crate::sweep_loft::LoftShape::from_rings(loft, rings).ok()
}

/// Every face under `shape` with the placement that maps its local frame
/// into the shape's frame.
fn placed_faces(
    topology: &Topology,
    shape: KShape,
    placement: Transform3,
    out: &mut Vec<(Transform3, KShape)>,
) {
    use cadpad_kernel::topology::ShapeKind;
    let placement = placement.compose(shape.placement());
    let children = match topology.kind(shape.id()) {
        Some(ShapeKind::Face) => {
            out.push((placement, shape));
            return;
        }
        Some(ShapeKind::Solid) => topology.solid_shells(shape),
        Some(ShapeKind::Shell) => topology.shell_faces(shape),
        Some(ShapeKind::Compound) => topology.compound_children(shape),
        _ => None,
    };
    for child in children.into_iter().flatten() {
        placed_faces(topology, *child, placement, out);
    }
}

/// Bounds of a placed face from samples of its outer wire, which bound a
/// plane face, and a cylinder face about an axis parallel to the walls the
/// healing looks for (its rims span it), up to the sampling margin.
fn face_edge_bounds(
    topology: &Topology,
    face: KShape,
    placement: Transform3,
) -> Option<crate::geometry::Bounds> {
    let wire = topology.face_outer_wire(face)?;
    let wire_placement = placement.compose(wire.placement());
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for edge in topology.wire_edges(wire)? {
        let curve = topology.edge_curve(*edge)?;
        let (t0, t1) = topology.edge_parameter_range(*edge)?;
        let edge_placement = wire_placement.compose(edge.placement());
        for i in 0..=16 {
            let point = edge_placement.transform_point(curve.point_at(t0 + (t1 - t0) * i as f64 / 16.0));
            for (axis, value) in [point.x, point.y, point.z].into_iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
    }
    if !min[0].is_finite() {
        return None;
    }
    // Sixteen chords per edge stand off a smooth boundary by well under a
    // thousandth of the face's size.
    let size = (0..3).map(|axis| max[axis] - min[axis]).fold(0.0, f64::max);
    let margin = 1.0e-3 * size;
    let min = [min[0] - margin, min[1] - margin, min[2] - margin];
    let max = [max[0] + margin, max[1] + margin, max[2] + margin];
    Some(crate::geometry::Bounds {
        min,
        max,
        size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
    })
}

/// Largest distance an extrude profile corner is moved onto a wall of the
/// solid it is combined with. Profiles authored to four decimals put corners
/// meant to lie on a bore up to ~5e-5 mm off it, and the boolean then leaves
/// slivers thinner than any tolerance it can stitch.
const EXTRUDE_HEAL_TOLERANCE: f64 = 1.0e-4;

/// A copy of an extrude whose straight-profile corners lie exactly on a wall
/// of `target` parallel to the extrusion (a cylinder about a parallel axis or
/// a plane containing the direction) when their edge runs within
/// [`EXTRUDE_HEAL_TOLERANCE`] of it alongside that face. Corners joining an
/// arc stay put. `None` when nothing moves.
pub(crate) fn heal_extrude_against(shape: &ExtrudeShape, target: &BrepShape) -> Option<ExtrudeShape> {
    let (u, v, d) = shape.frame();
    let (s0, s1) = shape.s_range();
    let project = |p: [f64; 3]| [dot3(p, u), dot3(p, v)];
    let origin_uv = project(shape.at);
    enum Wall {
        Circle { center: [f64; 2], radius: f64 },
        Line { point: [f64; 2], normal: [f64; 2] },
    }
    // Walk the kernel topology rather than the B-rep's face cache: building
    // that cache tessellates the whole target, which on a finely faceted
    // solid costs far more than the boolean the healing serves.
    let mut faces = Vec::new();
    placed_faces(&target.topology, target.root, Transform3::IDENTITY, &mut faces);
    let mut walls: Vec<(Wall, crate::geometry::Bounds)> = Vec::new();
    for (placement, face) in faces {
        let wall = match cadpad_kernel::geom::face_surface_geom(&target.topology, face) {
            Some(SurfaceGeom::Cylinder(cylinder)) => {
                let axis = placement.transform_vector(cylinder.axis.as_vector());
                if dot3([axis.x, axis.y, axis.z], d).abs() < 1.0 - 1.0e-12 {
                    continue;
                }
                let c = project(crate::brep::pt(placement.transform_point(cylinder.origin)));
                Wall::Circle {
                    center: [c[0] - origin_uv[0], c[1] - origin_uv[1]],
                    radius: cylinder.radius,
                }
            }
            Some(SurfaceGeom::Plane(plane)) => {
                let n = placement.transform_vector(plane.normal.as_vector());
                let n = [n.x, n.y, n.z];
                if dot3(n, d).abs() > 1.0e-12 {
                    continue;
                }
                let p = project(crate::brep::pt(placement.transform_point(plane.origin)));
                Wall::Line {
                    point: [p[0] - origin_uv[0], p[1] - origin_uv[1]],
                    normal: [dot3(n, u), dot3(n, v)],
                }
            }
            _ => continue,
        };
        let Some(bounds) = face_edge_bounds(&target.topology, face, placement) else {
            continue;
        };
        walls.push((wall, bounds));
    }
    if walls.is_empty() {
        return None;
    }
    // Whether the corner's edge, over the extrude's height, comes near the face.
    let near_face = |uv: [f64; 2], bounds: &crate::geometry::Bounds| {
        let a = shape.map_point(uv, s0);
        let b = shape.map_point(uv, s1);
        (0..3).all(|axis| {
            a[axis].min(b[axis]) <= bounds.max[axis] + EXTRUDE_HEAL_TOLERANCE
                && a[axis].max(b[axis]) >= bounds.min[axis] - EXTRUDE_HEAL_TOLERANCE
        })
    };
    let snap = |point: [f64; 2]| -> Option<[f64; 2]> {
        let mut current = point;
        let mut moved = false;
        // Two passes settle a corner where two walls meet.
        for _ in 0..2 {
            for (wall, bounds) in &walls {
                let foot = match wall {
                    Wall::Circle { center, radius } => {
                        let (dx, dy) = (current[0] - center[0], current[1] - center[1]);
                        let length = (dx * dx + dy * dy).sqrt();
                        if length <= 0.0 {
                            continue;
                        }
                        [center[0] + dx * radius / length, center[1] + dy * radius / length]
                    }
                    Wall::Line { point, normal } => {
                        let off = (current[0] - point[0]) * normal[0] + (current[1] - point[1]) * normal[1];
                        [current[0] - off * normal[0], current[1] - off * normal[1]]
                    }
                };
                let distance = ((foot[0] - current[0]).powi(2) + (foot[1] - current[1]).powi(2)).sqrt();
                if distance > 0.0 && distance <= EXTRUDE_HEAL_TOLERANCE && near_face(current, bounds) {
                    current = foot;
                    moved = true;
                }
            }
        }
        moved.then_some(current)
    };
    let mut healed = shape.clone();
    let mut changed = false;
    let mut heal_loop = |segments: &mut Vec<ProfileSegment>| {
        let count = segments.len();
        for index in 0..count {
            let next = (index + 1) % count;
            let (ProfileSegment::Line { end, .. }, ProfileSegment::Line { .. }) =
                (&segments[index], &segments[next])
            else {
                continue;
            };
            let Some(point) = snap(*end) else { continue };
            if let ProfileSegment::Line { end, .. } = &mut segments[index] {
                *end = point;
            }
            if let ProfileSegment::Line { start, .. } = &mut segments[next] {
                *start = point;
            }
            changed = true;
        }
    };
    heal_loop(&mut healed.profile.outer.segments);
    for hole in &mut healed.profile.holes {
        heal_loop(&mut hole.segments);
    }
    changed.then_some(healed)
}

/// Ruled loft through matched section rings, as exact planar facets: planar
/// caps on the first and last ring, and per band a strip between the two
/// rings' corners, merged by ring parameter. Where both rings have a corner
/// at the same parameter the strip uses one planar quad if it is planar, else
/// two triangles; elsewhere one triangle per corner. Shared rings keep the
/// same corner chain on both sides, so the shell closes.
fn build_section_loft_brep(
    loft: &crate::sweep_loft::SectionLoft,
    feature_id: &str,
) -> Option<(BrepShape, Vec<usize>)> {
    let all_rings = &loft.rings;
    let count = all_rings.first()?.len();
    if all_rings.len() < 2 || count < 3 || all_rings.iter().any(|ring| ring.len() != count) {
        return None;
    }
    // A ring on the straight rulings between its neighbours (as rings the
    // loft interpolates between two sections are) adds no geometry, only
    // near-duplicate corners that would stack into sliver faces. Keep the
    // first ring of each straight run of rulings.
    let mut kept = vec![0usize];
    for index in 1..all_rings.len() - 1 {
        let previous = &all_rings[*kept.last()?];
        let (ring, next) = (&all_rings[index], &all_rings[index + 1]);
        let on_rulings = (0..count).all(|k| {
            let chord = [next[k][0] - previous[k][0], next[k][1] - previous[k][1], next[k][2] - previous[k][2]];
            let offset = [ring[k][0] - previous[k][0], ring[k][1] - previous[k][1], ring[k][2] - previous[k][2]];
            let length = dot3(chord, chord).sqrt();
            let along = dot3(offset, chord);
            length > VERTEX_TOLERANCE
                && along > 0.0
                && along < length * length
                && dot3(cross3(offset, chord), cross3(offset, chord)).sqrt() / length
                    <= LOFT_PLANAR_TOLERANCE
        });
        if !on_rulings {
            kept.push(index);
        }
    }
    kept.push(all_rings.len() - 1);
    // Source band -> the kept band that contains it.
    let source_band: Vec<usize> = (0..all_rings.len() - 1)
        .map(|band| kept.partition_point(|&ring| ring <= band) - 1)
        .collect();
    let rings: Vec<&Vec<[f64; 3]>> = kept.iter().map(|&index| &all_rings[index]).collect();
    let last = rings.len() - 1;
    let own_corners: Vec<Vec<usize>> = rings.iter().map(|ring| loft_ring_corners(ring)).collect();
    // A band between two straight runs is a bilinear (twisted) patch. Keep
    // enough of the sampled columns across it that each strip stays within
    // LOFT_TWIST_TOLERANCE of planar; both rings of the band keep them, so
    // neighbouring bands share the same chain along every ring.
    let mut corners: Vec<BTreeSet<usize>> = own_corners
        .iter()
        .map(|columns| columns.iter().copied().collect())
        .collect();
    for band in 0..last {
        let (lower, upper) = (&rings[band], &rings[band + 1]);
        let mut spans: Vec<usize> = own_corners[band]
            .iter()
            .chain(&own_corners[band + 1])
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        spans.push(count);
        for pair in spans.windows(2) {
            let (a, c) = (pair[0], pair[1]);
            let quad = [lower[a], lower[c % count], upper[c % count], upper[a]];
            let twist = quad_off_plane(&quad);
            if twist <= LOFT_TWIST_TOLERANCE || c - a < 2 {
                continue;
            }
            let pieces = ((twist / LOFT_TWIST_TOLERANCE).ceil() as usize).clamp(2, c - a);
            for piece in 1..pieces {
                let column = a + (piece * (c - a) + pieces / 2) / pieces;
                corners[band].insert(column);
                corners[band + 1].insert(column);
            }
        }
    }
    let corners: Vec<Vec<usize>> = corners
        .into_iter()
        .map(|columns| columns.into_iter().collect())
        .collect();
    eprintln!(
        "loft {feature_id}: {} rings x {count} samples -> {} kept columns",
        rings.len(),
        corners.iter().map(Vec::len).sum::<usize>()
    );
    let chain = |ring: usize| -> Vec<[f64; 3]> {
        corners[ring].iter().map(|&index| rings[ring][index]).collect()
    };
    let mut polygons: Vec<(LoftFacet, Vec<[f64; 3]>)> = Vec::new();
    polygons.push((LoftFacet::Start, chain(0).into_iter().rev().collect()));
    polygons.push((LoftFacet::End, chain(last)));
    for band in 0..last {
        let (lower, upper) = (&rings[band], &rings[band + 1]);
        // Corner columns, closed by repeating column 0 at parameter `count`.
        let mut low = corners[band].clone();
        let mut high = corners[band + 1].clone();
        low.push(count);
        high.push(count);
        let at = |ring: &[[f64; 3]], column: usize| ring[column % count];
        let (mut i, mut j) = (0usize, 0usize);
        while i + 1 < low.len() || j + 1 < high.len() {
            let next_low = low.get(i + 1).copied().unwrap_or(usize::MAX);
            let next_high = high.get(j + 1).copied().unwrap_or(usize::MAX);
            let (l0, u0) = (at(lower, low[i]), at(upper, high[j]));
            if next_low == next_high {
                let quad = [l0, at(lower, next_low), at(upper, next_high), u0];
                if quad_off_plane(&quad) <= LOFT_PLANAR_TOLERANCE {
                    polygons.push((LoftFacet::Side(band), quad.to_vec()));
                } else {
                    polygons.push((LoftFacet::Side(band), vec![quad[0], quad[1], quad[2]]));
                    polygons.push((LoftFacet::Side(band), vec![quad[0], quad[2], quad[3]]));
                }
                i += 1;
                j += 1;
            } else if next_low < next_high {
                polygons.push((LoftFacet::Side(band), vec![l0, at(lower, next_low), u0]));
                i += 1;
            } else {
                polygons.push((LoftFacet::Side(band), vec![l0, at(upper, next_high), u0]));
                j += 1;
            }
        }
    }
    // Orient every loop counter-clockwise about the outward normal.
    let signed_volume: f64 = polygons
        .iter()
        .map(|(_, points)| {
            (1..points.len() - 1)
                .map(|i| dot3(points[0], cross3(points[i], points[i + 1])))
                .sum::<f64>()
        })
        .sum();
    if !signed_volume.is_finite() || signed_volume.abs() <= 1.0e-12 {
        return None;
    }
    if signed_volume < 0.0 {
        for (_, points) in &mut polygons {
            points.reverse();
        }
    }
    let mut builder = Builder::new();
    let mut faces = Vec::with_capacity(polygons.len());
    let mut facets = Vec::with_capacity(polygons.len());
    for (facet, points) in &polygons {
        if let Some(face) = planar_polygon_face(&mut builder, points)? {
            faces.push(face);
            facets.push(*facet);
        }
    }
    let (topology, root) = builder.finish(&faces)?;
    let mut roles: BTreeMap<ShapeId, Vec<String>> = BTreeMap::new();
    for (face, facet) in faces.iter().zip(&facets) {
        let role = match facet {
            LoftFacet::Start => "start",
            LoftFacet::End => "end",
            LoftFacet::Side(_) => "side",
        };
        roles.insert(face.id(), vec![format!("{feature_id}/{role}")]);
    }
    let brep = BrepShape::new(feature_id, topology, root, roles).ok()?;
    // Source face i -> first kernel facet carrying it (start, end, bands).
    let mut mapping = Vec::with_capacity(2 + source_band.len());
    for wanted in [LoftFacet::Start, LoftFacet::End]
        .into_iter()
        .chain(source_band.iter().map(|&band| LoftFacet::Side(band)))
    {
        let face = faces[facets.iter().position(|facet| *facet == wanted)?];
        mapping.push(brep.faces.iter().position(|id| *id == face.id())?);
    }
    Some((brep, mapping))
}

/// Untrimmed polygon helix sweep: one exact `HelicalSurface` face per profile
/// edge (in the shape's counter-clockwise polygon order) followed by the start
/// and end caps, which are planar copies of the profile at `t = 0` and
/// `t = height`. Circle and rectangle helix sweeps are not converted: a circle
/// profile is not a straight edge and the rectangle variant is trimmed
/// axially.
fn build_helix_sweep(shape: &HelixSweepShape) -> Option<(Topology, KShape)> {
    let polygon = shape.polygon_profile()?;
    let count = polygon.len();
    let height = shape.height;
    let rate = shape.handed * TAU / shape.lead;
    let ascending = shape.handed > 0.0;
    let radial_at = |angle: f64| {
        let (sin, cos) = angle.sin_cos();
        add3(scale3(shape.u, cos), scale3(shape.v, sin))
    };
    let at = |t: f64, point: [f64; 2]| {
        add3(
            shape.center,
            add3(
                scale3(radial_at(shape.start_angle + rate * t), shape.radius + point[0]),
                scale3(shape.normal, t + point[1]),
            ),
        )
    };
    let axis = Axis3::new(p3(shape.center), d3(shape.normal)?);
    let x_axis = d3(radial_at(shape.start_angle))?;
    let mut builder = Builder::new();

    // One helical edge per profile vertex, traced over the full travel.
    let mut helices = Vec::with_capacity(count);
    for point in polygon {
        let origin = add3(shape.center, scale3(shape.normal, point[1]));
        let helix = Helix::with_x_axis(
            Axis3::new(p3(origin), d3(shape.normal)?),
            x_axis,
            shape.radius + point[0],
            shape.handed * shape.lead,
        )?;
        let range = if ascending {
            (0.0, rate * height)
        } else {
            (rate * height, 0.0)
        };
        helices.push(builder.edge(CurveGeom::Helix(helix), range)?);
    }

    let mut faces = Vec::with_capacity(count + 2);
    for index in 0..count {
        let next = (index + 1) % count;
        let (a, b) = (polygon[index], polygon[next]);
        let surface = HelicalSurface::new(
            axis,
            x_axis,
            shape.radius,
            shape.lead,
            shape.handed,
            height,
            [a, b],
        )?;
        // Outward side normal in the (radial, axial) plane for a CCW polygon.
        let outward_2d = [b[1] - a[1], -(b[0] - a[0])];
        let outward = add3(
            scale3(radial_at(shape.start_angle + rate * 0.5 * height), outward_2d[0]),
            scale3(shape.normal, outward_2d[1]),
        );
        let natural = SurfaceGeom::Helical(surface).normal(0.5 * height, 0.5)?;
        let reversed = natural.dot(v3(outward)) < 0.0;

        let (top, top_forward) = builder.line_between(at(height, a), at(height, b))?;
        let (bottom, bottom_forward) = builder.line_between(at(0.0, a), at(0.0, b))?;
        // Helix pcurves run along the curve's own direction, which follows
        // increasing `u` only for a positive handedness.
        let along_u = |v: f64| {
            if ascending {
                ([0.0, v], [height, v])
            } else {
                ([height, v], [0.0, v])
            }
        };
        let (low_start, low_end) = along_u(0.0);
        let (high_start, high_end) = along_u(1.0);
        let (top_v0, top_v1) = if top_forward { (0.0, 1.0) } else { (1.0, 0.0) };
        let (bottom_v0, bottom_v1) = if bottom_forward { (0.0, 1.0) } else { (1.0, 0.0) };
        // Counter-clockwise about the natural normal in (u, v).
        let mut uses = vec![
            Use::with(helices[index], ascending, low_start, low_end),
            Use::with(top, top_forward, [height, top_v0], [height, top_v1]),
            Use::with(helices[next], !ascending, high_start, high_end),
            Use::with(bottom, !bottom_forward, [0.0, bottom_v0], [0.0, bottom_v1]),
        ];
        if reversed {
            uses.reverse();
            for u in &mut uses {
                u.forward = !u.forward;
            }
        }
        faces.push(builder.face(SurfaceGeom::Helical(surface), reversed, &[uses])?);
    }

    for upper in [false, true] {
        let t = if upper { height } else { 0.0 };
        let (sin, cos) = (shape.start_angle + rate * t).sin_cos();
        let tangent = add3(scale3(shape.u, -sin), scale3(shape.v, cos));
        let outward = scale3(tangent, if upper { shape.handed } else { -shape.handed });
        let mut points: Vec<[f64; 3]> = polygon.iter().map(|point| at(t, *point)).collect();
        let mut newell = [0.0; 3];
        for index in 0..count {
            let c = cross3(points[index], points[(index + 1) % count]);
            newell = add3(newell, c);
        }
        if dot3(newell, outward) < 0.0 {
            points.reverse();
        }
        let plane = plane_surface(points[0], outward, radial_at(shape.start_angle + rate * t))?;
        let mut uses = Vec::with_capacity(count);
        for index in 0..count {
            let (edge, forward) =
                builder.line_between(points[index], points[(index + 1) % count])?;
            uses.push(builder.plane_use(edge, forward, &plane));
        }
        faces.push(builder.face(SurfaceGeom::Plane(plane), false, &[uses])?);
    }
    builder.finish(&faces)
}

/// Marks a source face that has no kernel face (a revolve profile segment
/// lying on the axis sweeps no area).
const NO_FACE: usize = usize::MAX;

/// Profile radius below which a point is treated as lying on the revolve axis.
const AXIS_TOLERANCE: f64 = 1.0e-9;

/// One end of a revolved band face: a shared ring circle, or a point on the
/// axis.
#[derive(Clone, Copy)]
enum BandEnd {
    Ring(usize),
    /// On the axis. Sphere poles carry a degenerate edge, as in
    /// [`build_sphere`]; a cone apex has none, as in [`build_cone`].
    Pole(Option<usize>),
}

/// The meridian edge at revolve angle zero with the surface `v` parameter at
/// its curve start and end.
struct Seam {
    edge: usize,
    v_start: f64,
    v_end: f64,
}

/// Exact full-turn revolve: every profile segment becomes one face of
/// revolution (plane, cylinder, cone, sphere or torus) whose surface `u` is the
/// revolve angle measured from the shape's radial direction. Each loop's faces
/// form one shell (holes give void shells). Returns the solid and, per source
/// face index, the kernel face it became.
fn build_revolve(shape: &RevolveShape) -> Option<(Topology, KShape, Vec<Option<KShape>>)> {
    if shape.profile.loops().any(|(l, _)| l.curve().is_some()) {
        return None;
    }
    let at = shape.at;
    let axial = shape.axial();
    let radial = shape.radial();
    let meridian_normal = cross3(radial, axial);
    let point = |r: f64, z: f64| add3(at, add3(scale3(radial, r), scale3(axial, z)));
    let axis_point = |z: f64| add3(at, scale3(axial, z));

    let mut builder = Builder::new();
    let mut rings: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    let mut ring = |builder: &mut Builder, r: f64, z: f64| -> Option<usize> {
        let key = ((r * 1.0e7).round() as i64, (z * 1.0e7).round() as i64);
        if let Some(edge) = rings.get(&key) {
            return Some(*edge);
        }
        let edge = circle_edge(builder, axis_point(z), axial, radial, r)?;
        rings.insert(key, edge);
        Some(edge)
    };

    let mut shells = Vec::new();
    let mut source_faces = Vec::with_capacity(shape.face_count());
    for (loop_value, _) in shape.profile.loops() {
        let mut faces = Vec::new();
        for segment in &loop_value.segments {
            let face = revolve_face(&mut builder, &mut ring, segment, at, axial, radial, meridian_normal, &point)?;
            if let Some(face) = face {
                faces.push(face);
            }
            source_faces.push(face);
        }
        if !faces.is_empty() {
            shells.push(faces);
        }
    }
    let mut shell_shapes = Vec::with_capacity(shells.len());
    for faces in &shells {
        shell_shapes.push(builder.topology.add_shell(faces).ok()?);
    }
    let solid = builder.topology.add_solid(&shell_shapes).ok()?;
    Some((builder.topology, solid, source_faces))
}

/// Build the face swept by one profile segment; the inner `None` means the
/// segment lies on the axis and sweeps nothing.
#[allow(clippy::too_many_arguments)]
fn revolve_face(
    builder: &mut Builder,
    ring: &mut impl FnMut(&mut Builder, f64, f64) -> Option<usize>,
    segment: &ProfileSegment,
    at: [f64; 3],
    axial: [f64; 3],
    radial: [f64; 3],
    meridian_normal: [f64; 3],
    point: &impl Fn(f64, f64) -> [f64; 3],
) -> Option<Option<KShape>> {
    let [r0, z0] = segment.start();
    let [r1, z1] = segment.end();
    let on_axis = |r: f64| r <= AXIS_TOLERANCE;
    let axis_point = |z: f64| add3(at, scale3(axial, z));
    let in_meridian = |v: [f64; 2]| add3(scale3(radial, v[0]), scale3(axial, v[1]));
    match segment {
        ProfileSegment::Line { .. } => {
            let (dr, dz) = (r1 - r0, z1 - z0);
            let length = (dr * dr + dz * dz).sqrt();
            if length <= AXIS_TOLERANCE || (on_axis(r0) && on_axis(r1)) {
                return Some(None);
            }
            // Material lies left of the travel direction (outer loops run
            // counter-clockwise, holes clockwise).
            let outward = [dz / length, -dr / length];
            if dz.abs() <= AXIS_TOLERANCE {
                // Disk or annulus; circles run counter-clockwise about +axial.
                let z = 0.5 * (z0 + z1);
                let up = outward[1] > 0.0;
                let normal = if up { axial } else { neg3(axial) };
                let plane = plane_surface(axis_point(z), normal, radial)?;
                let (outer, inner) = (r0.max(r1), r0.min(r1));
                let mut loops = vec![vec![Use::plain(ring(builder, outer, z)?, up)]];
                if !on_axis(inner) {
                    loops.push(vec![Use::plain(ring(builder, inner, z)?, !up)]);
                }
                return Some(Some(builder.face(SurfaceGeom::Plane(plane), false, &loops)?));
            }
            let (surface, s_u, v_of): (SurfaceGeom, f64, Box<dyn Fn(f64, f64) -> f64>) =
                if dr.abs() <= AXIS_TOLERANCE {
                    let r = 0.5 * (r0 + r1);
                    let cylinder = Cylinder::with_x_axis(p3(at), d3(axial)?, d3(radial)?, r)?;
                    (SurfaceGeom::Cylinder(cylinder), 1.0, Box::new(|_r, z| z))
                } else {
                    let slope = dr / dz;
                    let tangent = slope.abs();
                    let widening = slope > 0.0;
                    let cone_axis = if widening { axial } else { neg3(axial) };
                    let apex = axis_point(z0 - r0 / slope);
                    let cone =
                        Cone::with_x_axis(p3(apex), d3(cone_axis)?, d3(radial)?, tangent.atan())?;
                    let s_u = if widening { 1.0 } else { -1.0 };
                    (SurfaceGeom::Cone(cone), s_u, Box::new(move |r, _z| r / tangent))
                };
            let edge = builder.segment(point(r0, z0), point(r1, z1))?;
            let seam = Seam {
                edge,
                v_start: v_of(r0, z0),
                v_end: v_of(r1, z1),
            };
            let end = |builder: &mut Builder, ring: &mut dyn FnMut(&mut Builder, f64, f64) -> Option<usize>, r: f64, z: f64| {
                if on_axis(r) {
                    Some(BandEnd::Pole(None))
                } else {
                    ring(builder, r, z).map(BandEnd::Ring)
                }
            };
            let start_end = end(builder, ring, r0, z0)?;
            let finish_end = end(builder, ring, r1, z1)?;
            let sample = point(0.5 * (r0 + r1), 0.5 * (z0 + z1));
            let face = revolve_band(
                builder,
                surface,
                s_u,
                &seam,
                start_end,
                finish_end,
                sample,
                in_meridian(outward),
            )?;
            Some(Some(face))
        }
        ProfileSegment::Arc {
            center,
            radius,
            sweep,
            ..
        } => {
            let [cr, cz] = *center;
            let rho = *radius;
            let full = segment.is_full_circle();
            let sphere = cr.abs() <= AXIS_TOLERANCE;
            if !sphere && (cr < 0.0 || rho >= cr - AXIS_TOLERANCE) {
                // A torus whose tube reaches the axis self-intersects.
                return None;
            }
            if sphere && full {
                return None;
            }
            let angle = |r: f64, z: f64| (z - cz).atan2(r - cr);
            let theta_start = angle(r0, z0);
            let (theta_start, theta_end) = if sphere {
                let clamp = |t: f64| t.clamp(-FRAC_PI_2, FRAC_PI_2);
                (clamp(theta_start), clamp(angle(r1, z1)))
            } else if full {
                let start = theta_start.rem_euclid(TAU);
                (start, start + TAU)
            } else {
                let shift = theta_start.min(theta_start + sweep).div_euclid(TAU) * TAU;
                (theta_start - shift, theta_start + sweep - shift)
            };
            let (lo, hi) = if full {
                (theta_start, theta_end)
            } else {
                (theta_start.min(theta_end), theta_start.max(theta_end))
            };
            if hi - lo <= 1.0e-12 {
                return Some(None);
            }
            let close_to = |t: f64, target: [f64; 2]| {
                let [r, z] = [cr + rho * t.cos(), cz + rho * t.sin()];
                (r - target[0]).hypot(z - target[1]) <= 1.0e-7 * rho.max(1.0)
            };
            if !full && !(close_to(theta_start, [r0, z0]) && close_to(theta_end, [r1, z1])) {
                return None;
            }
            let circle = Circle::with_x_axis(
                p3(point(cr, cz)),
                d3(meridian_normal)?,
                d3(radial)?,
                rho,
            )?;
            let edge = builder.edge(CurveGeom::Arc(KArc::new(circle, lo, hi - lo)), (lo, hi))?;
            let seam = Seam {
                edge,
                v_start: lo,
                v_end: hi,
            };
            let profile_at = |t: f64| [cr + rho * t.cos(), cz + rho * t.sin()];
            let mut end = |builder: &mut Builder, t: f64| -> Option<BandEnd> {
                let [r, z] = profile_at(t);
                if on_axis(r) {
                    let pole = point(0.0, z);
                    Some(BandEnd::Pole(Some(builder.segment(pole, pole)?)))
                } else {
                    ring(builder, r, z).map(BandEnd::Ring)
                }
            };
            let start_end = end(builder, lo)?;
            let finish_end = if full { start_end } else { end(builder, hi)? };
            let surface = if sphere {
                SurfaceGeom::Sphere(Sphere::with_x_axis(
                    p3(axis_point(cz)),
                    d3(axial)?,
                    d3(radial)?,
                    rho,
                )?)
            } else {
                SurfaceGeom::Torus(Torus::with_x_axis(
                    p3(axis_point(cz)),
                    d3(axial)?,
                    d3(radial)?,
                    cr,
                    rho,
                )?)
            };
            // Counter-clockwise arcs keep the material inside the circle.
            let mid = 0.5 * (lo + hi);
            let [mr, mz] = profile_at(mid);
            let outward = scale3(in_meridian([mid.cos(), mid.sin()]), sweep.signum());
            let face = revolve_band(
                builder,
                surface,
                1.0,
                &seam,
                start_end,
                finish_end,
                point(mr, mz),
                outward,
            )?;
            Some(Some(face))
        }
    }
}

/// One periodic band face of revolution over `u` in `[0, 2*pi]`, bounded by
/// the seam at `u = 0` and `u = 2*pi` and by the two ends at the seam's `v`
/// extremes. `s_u` is `+1` when `u` grows with the ring circles' parameter and
/// `-1` when it runs against it. The face is reversed when the surface's
/// natural normal at `sample` points against `outward`; its loop then runs
/// clockwise in `(u, v)` instead of counter-clockwise.
#[allow(clippy::too_many_arguments)]
fn revolve_band(
    builder: &mut Builder,
    surface: SurfaceGeom,
    s_u: f64,
    seam: &Seam,
    start_end: BandEnd,
    finish_end: BandEnd,
    sample: [f64; 3],
    outward: [f64; 3],
) -> Option<KShape> {
    let rising = seam.v_start < seam.v_end;
    let (low, high) = if rising {
        (start_end, finish_end)
    } else {
        (finish_end, start_end)
    };
    let (v_low, v_high) = (
        seam.v_start.min(seam.v_end),
        seam.v_start.max(seam.v_end),
    );
    let along_ring = |edge: usize, v: f64, forward_in_u: bool| {
        // Ring circles run with the revolve angle; their pcurve follows the
        // curve's own direction.
        let (start, end) = if s_u > 0.0 {
            ([0.0, v], [TAU, v])
        } else {
            ([TAU, v], [0.0, v])
        };
        Use::with(edge, (s_u > 0.0) == forward_in_u, start, end)
    };
    let mut uses = Vec::with_capacity(4);
    match low {
        BandEnd::Ring(edge) => uses.push(along_ring(edge, v_low, true)),
        BandEnd::Pole(Some(edge)) => uses.push(Use::with(edge, true, [0.0, v_low], [TAU, v_low])),
        BandEnd::Pole(None) => {}
    }
    uses.push(Use::with(
        seam.edge,
        rising,
        [TAU, seam.v_start],
        [TAU, seam.v_end],
    ));
    match high {
        BandEnd::Ring(edge) => uses.push(along_ring(edge, v_high, false)),
        BandEnd::Pole(Some(edge)) => {
            uses.push(Use::with(edge, false, [0.0, v_high], [TAU, v_high]))
        }
        BandEnd::Pole(None) => {}
    }
    uses.push(Use::with(
        seam.edge,
        !rising,
        [0.0, seam.v_start],
        [0.0, seam.v_end],
    ));
    let v_mid = 0.5 * (v_low + v_high);
    // Guard the parameter bookkeeping: angle zero must land on the sample.
    let scale = sample.iter().fold(1.0_f64, |m, c| m.max(c.abs()));
    if surface.eval(0.0, v_mid).distance(p3(sample)) > 1.0e-7 * scale {
        return None;
    }
    let normal = surface.normal(0.0, v_mid)?;
    let reversed = normal.dot(v3(outward)) < 0.0;
    if reversed {
        // A reversed occurrence walks its loop clockwise in (u, v).
        uses.reverse();
        for u in &mut uses {
            u.forward = !u.forward;
        }
    }
    builder.face(surface, reversed, &[uses])
}

// ---------------------------------------------------------------------------
// Face matching and role transfer
// ---------------------------------------------------------------------------

fn close(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

fn faces_match(source: &FaceInfo, kernel: &FaceInfo) -> bool {
    if source.type_code != kernel.type_code {
        return false;
    }
    let scale = source.area.abs().max(kernel.area.abs()).max(1.0);
    if !close(source.area, kernel.area, AREA_RELATIVE * scale) {
        return false;
    }
    let center_tolerance = MATCH_TOLERANCE * 10.0
        + 1.0e-9 * source.center.iter().map(|c| c.abs()).fold(0.0, f64::max);
    if (0..3).any(|axis| !close(source.center[axis], kernel.center[axis], center_tolerance)) {
        return false;
    }
    match (source.normal, kernel.normal) {
        (Some(a), Some(b)) => {
            if (0..3).any(|axis| !close(a[axis], b[axis], 1.0e-6)) {
                return false;
            }
        }
        (None, None) => {}
        _ => return false,
    }
    let optional = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => close(a, b, MATCH_TOLERANCE * 10.0),
        (None, None) => true,
        _ => false,
    };
    if !optional(source.radius, kernel.radius) {
        return false;
    }
    match (
        source.bottom_radius,
        source.top_radius,
        kernel.bottom_radius,
        kernel.top_radius,
    ) {
        (Some(sb), Some(st), Some(kb), Some(kt)) => {
            let direct = close(sb, kb, MATCH_TOLERANCE * 10.0) && close(st, kt, MATCH_TOLERANCE * 10.0);
            let swapped = close(sb, kt, MATCH_TOLERANCE * 10.0) && close(st, kb, MATCH_TOLERANCE * 10.0);
            direct || swapped
        }
        (None, None, None, None) => true,
        _ => false,
    }
}

/// Map every source face index to its unique matching kernel face index.
fn match_faces(source: &Shape, brep: &BrepShape) -> Option<Vec<usize>> {
    let count = source.face_count();
    if count != brep.face_count() {
        return None;
    }
    let kernel: Vec<FaceInfo> = (0..count).map(|index| brep.face_info(index)).collect();
    let mut mapping = Vec::with_capacity(count);
    let mut used = vec![false; count];
    for index in 0..count {
        let info = source.face_info(index);
        let mut candidates = (0..count).filter(|j| faces_match(&info, &kernel[*j]));
        let found = candidates.next()?;
        if candidates.next().is_some() || used[found] {
            return None;
        }
        used[found] = true;
        mapping.push(found);
    }
    Some(mapping)
}

fn assign_roles(source: &Shape, mut brep: BrepShape, mapping: &[usize]) -> Option<BrepShape> {
    let mut roles: Vec<Vec<String>> = vec![Vec::new(); brep.face_count()];
    for (role, index) in source.feature_roles() {
        let target = *mapping.get(index)?;
        if target == NO_FACE {
            continue;
        }
        roles[target].push(role);
    }
    brep = brep.with_roles(roles);
    Some(brep)
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

fn quaternion_from_matrix(matrix: &Mat3) -> Option<Quaternion> {
    let m = matrix.0;
    let trace = m[0][0] + m[1][1] + m[2][2];
    let (w, x, y, z) = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        (0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s)
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        ((m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s)
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        ((m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s)
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        ((m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s)
    };
    Quaternion::new(w, x, y, z)
}

fn build_geometry(shape: &Shape) -> Option<(Topology, KShape)> {
    match shape {
        Shape::Box(s) => build_box(s),
        Shape::Cylinder(s) => build_cylinder(s),
        Shape::Cone(s) => build_cone(s),
        Shape::Sphere(s) => build_sphere(s),
        Shape::Extrude(s) => build_extrude(s),
        Shape::CylinderWithHole(s) => build_extrude(&s.extrude_shape()),
        Shape::ChamferedBox(s) => build_extrude(&s.extrude),
        Shape::ProfiledBox(s) => build_extrude(&s.extrude),
        Shape::FilletedExtrude(s) => build_extrude(&s.extrude),
        _ => None,
    }
}

fn replay_boolean_operands(boolean: &crate::booleans::BooleanBoxShape) -> Option<BrepShape> {
    let first = boolean.operands.first()?;
    if !matches!(first.operation.as_str(), "add" | "fuse") {
        return None;
    }
    if !boolean.operands[1..]
        .iter()
        .all(|op| matches!(op.operation.as_str(), "add" | "fuse" | "cut" | "intersect"))
    {
        return None;
    }
    let mut current = Shape::Box(crate::geometry::BoxShape {
        min: first.min,
        max: first.max,
        feature_id: first.feature_id.clone(),
    });
    for op in &boolean.operands[1..] {
        let tool = Shape::Box(crate::geometry::BoxShape {
            min: op.min,
            max: op.max,
            feature_id: op.feature_id.clone(),
        });
        let bop = match op.operation.as_str() {
            "add" | "fuse" => cadpad_kernel::boolean::BooleanOp::Fuse,
            "cut" => cadpad_kernel::boolean::BooleanOp::Cut,
            "intersect" => cadpad_kernel::boolean::BooleanOp::Common,
            _ => return None,
        };
        current = crate::brep::brep_boolean(&current, &tool, bop, &op.feature_id).ok()?;
    }
    let target_volume = boolean.volume();
    if (current.volume() - target_volume).abs() > 1.0e-5 * target_volume.max(1.0) {
        return None;
    }
    to_brep(&current)
}

fn assign_boolean_box_roles(
    boolean: &crate::booleans::BooleanBoxShape,
    brep: BrepShape,
) -> BrepShape {
    let mut source_roles: Vec<Vec<String>> = vec![Vec::new(); boolean.faces.len()];
    for (role, index) in boolean.feature_roles() {
        if let Some(slot) = source_roles.get_mut(index) {
            slot.push(role);
        }
    }
    let tol = MATCH_TOLERANCE * 10.0;
    let mut roles: Vec<Vec<String>> = vec![Vec::new(); brep.face_count()];
    for (k_idx, role_slot) in roles.iter_mut().enumerate() {
        let info = brep.face_info(k_idx);
        let Some(kn) = info.normal else { continue };
        for (f_idx, face) in boolean.faces.iter().enumerate() {
            let fn_vec = face.normal();
            if (0..3).any(|a| !close(fn_vec[a], kn[a], 1.0e-5)) {
                continue;
            }
            if !close(face.plane, info.center[face.axis], tol) {
                continue;
            }
            let inside = (0..3).all(|a| {
                a == face.axis
                    || (info.center[a] >= face.min[a] - tol && info.center[a] <= face.max[a] + tol)
            });
            if inside {
                *role_slot = source_roles[f_idx].clone();
                break;
            }
        }
    }
    brep.with_roles(roles)
}

fn build_boolean_box(boolean: &crate::booleans::BooleanBoxShape) -> Option<BrepShape> {
    if let Some(brep) = replay_boolean_operands(boolean) {
        return Some(brep);
    }
    if boolean.solids.is_empty() {
        return None;
    }
    let feature_id = boolean.feature_id();
    let mut solid_breps = Vec::new();
    for solid in &boolean.solids {
        if solid.is_empty() {
            continue;
        }
        let mut current = Shape::Box(crate::geometry::BoxShape {
            min: solid[0].min,
            max: solid[0].max,
            feature_id: feature_id.to_owned(),
        });
        for cell in &solid[1..] {
            let tool = Shape::Box(crate::geometry::BoxShape {
                min: cell.min,
                max: cell.max,
                feature_id: feature_id.to_owned(),
            });
            current = crate::brep::brep_boolean(
                &current,
                &tool,
                cadpad_kernel::boolean::BooleanOp::Fuse,
                feature_id,
            )
            .ok()?;
        }
        solid_breps.push(to_brep(&current)?);
    }
    if solid_breps.is_empty() {
        return None;
    }
    let brep = if solid_breps.len() == 1 {
        solid_breps.into_iter().next()?
    } else {
        let mut topology = Topology::new();
        let mut roots = Vec::with_capacity(solid_breps.len());
        for part in &solid_breps {
            roots.push(topology.append(&part.topology, part.root));
        }
        let root = topology.add_compound(&roots).ok()?;
        BrepShape::new(feature_id, topology, root, BTreeMap::new()).ok()?
    };
    Some(assign_boolean_box_roles(boolean, brep))
}

/// Convert `shape` to exact kernel geometry without roles; returns the brep
/// and the map from source face index to brep face index.
fn convert_geometry(shape: &Shape) -> Option<(BrepShape, Vec<usize>)> {
    match shape {
        Shape::Transformed(transformed) => {
            if transformed.rotation.det() <= 0.0 {
                return None;
            }
            let (inner, mapping) = convert_geometry(&transformed.inner)?;
            let placement = Transform3::from_translation_rotation(
                v3(transformed.translation),
                quaternion_from_matrix(&transformed.rotation)?,
            );
            let roles = face_role_map(&inner);
            let brep = BrepShape::new(
                shape.feature_id(),
                inner.topology.clone(),
                inner.root.transformed(placement),
                roles,
            )
            .ok()?;
            Some((brep, mapping))
        }
        Shape::Compound(compound) => {
            if !compound.cuts.is_empty() || compound.shapes.is_empty() {
                return None;
            }
            let mut topology = Topology::new();
            let mut roots = Vec::new();
            let mut mapping = Vec::new();
            let mut base = 0usize;
            for child in &compound.shapes {
                let (converted, child_mapping) = convert_geometry(child)?;
                roots.push(topology.append(&converted.topology, converted.root));
                mapping.extend(
                    child_mapping
                        .into_iter()
                        .map(|index| if index == NO_FACE { index } else { base + index }),
                );
                base += converted.face_count();
            }
            let root = if roots.len() == 1 {
                roots[0]
            } else {
                topology.add_compound(&roots).ok()?
            };
            let brep =
                BrepShape::new(shape.feature_id(), topology, root, BTreeMap::new()).ok()?;
            Some((brep, mapping))
        }
        Shape::Brep(brep) => {
            let mapping = (0..brep.face_count()).collect();
            Some(((**brep).clone(), mapping))
        }
        Shape::BooleanBox(boolean) => {
            let brep = build_boolean_box(boolean)?;
            let mapping = match_faces(shape, &brep).unwrap_or_default();
            Some((brep, mapping))
        }
        Shape::Revolve(revolve) => {
            let (topology, root, faces) = build_revolve(revolve)?;
            let brep =
                BrepShape::new(shape.feature_id(), topology, root, BTreeMap::new()).ok()?;
            let mapping = faces
                .iter()
                .map(|face| match face {
                    Some(face) => brep.faces.iter().position(|id| *id == face.id()),
                    None => Some(NO_FACE),
                })
                .collect::<Option<Vec<_>>>()?;
            Some((brep, mapping))
        }
        Shape::Loft(loft) => match loft.general() {
            Some(general) => build_section_loft_brep(general, &loft.feature_id),
            None => {
                let brep = build_circular_loft_brep(loft)?;
                let mapping = (0..brep.face_count()).collect();
                Some((brep, mapping))
            }
        },
        Shape::HelixSweep(helix) => {
            // Faces are built in the shape's own order, so the map is the identity.
            let (topology, root) = build_helix_sweep(helix)?;
            let brep =
                BrepShape::new(shape.feature_id(), topology, root, BTreeMap::new()).ok()?;
            if brep.face_count() != shape.face_count() {
                return None;
            }
            let mapping = (0..brep.face_count()).collect();
            Some((brep, mapping))
        }
        leaf => {
            let (topology, root) = build_geometry(leaf)?;
            let brep =
                BrepShape::new(leaf.feature_id(), topology, root, BTreeMap::new()).ok()?;
            let mapping = match_faces(leaf, &brep)?;
            Some((brep, mapping))
        }
    }
}

/// `shape` as a kernel solid, turned by `rotation` and then moved.
pub(crate) fn to_placed_brep(
    shape: &Shape,
    rotation: Mat3,
    translation: [f64; 3],
) -> Option<BrepShape> {
    if rotation.det() <= 0.0 {
        return None;
    }
    let brep = to_brep(shape)?;
    let placement = Transform3::from_translation_rotation(
        v3(translation),
        quaternion_from_matrix(&rotation)?,
    );
    let roles = face_role_map(&brep);
    BrepShape::new_intermediate(
        shape.feature_id(),
        brep.topology.clone(),
        brep.root.transformed(placement),
        roles,
    )
    .ok()
}

fn face_role_map(brep: &BrepShape) -> BTreeMap<ShapeId, Vec<String>> {
    brep.faces
        .iter()
        .zip(brep.face_roles.iter())
        .map(|(id, roles)| (*id, roles.clone()))
        .collect()
}

fn build_compound_child_with_cuts(
    child: &Shape,
    cuts: &[Shape],
    cut_breps: &[BrepShape],
) -> Option<BrepShape> {
    let mut current = to_brep(child)?;
    let child_bounds = child.bounds();
    for (cut, cut_brep) in cuts.iter().zip(cut_breps) {
        // A cut whose interior does not overlap this additive child cannot
        // alter it; skipping it avoids boundary-touch boolean failures.
        let cut_bounds = cut.bounds();
        let overlaps = (0..3).all(|axis| {
            let lo = child_bounds.min[axis].max(cut_bounds.min[axis]);
            let hi = child_bounds.max[axis].min(cut_bounds.max[axis]);
            hi - lo > MATCH_TOLERANCE
        });
        if !overlaps {
            continue;
        }
        current = crate::brep::brep_boolean_intermediate(
            &current,
            cut_brep,
            cadpad_kernel::boolean::BooleanOp::Cut,
            cut.feature_id(),
        )
        .ok()?;
    }
    Some(current)
}

/// Re-runs (serially) the per-child cut sequence of
/// `build_compound_child_with_cuts` and returns the first real failure, so a
/// failed compound conversion can report its actual cause.
pub(crate) fn explain_compound_cut_failure(
    compound: &crate::compound::CompoundShape,
) -> Option<crate::WorkerError> {
    let mut cut_breps = Vec::with_capacity(compound.cuts.len());
    for cut in &compound.cuts {
        match to_brep(cut) {
            Some(brep) => cut_breps.push(brep),
            None => {
                let id = cut.feature_id();
                return Some(
                    crate::WorkerError::new(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Feature `{id}` boolean cut tool `{}` cannot be converted to a B-rep solid by the candidate kernel",
                            cut.kind()
                        ),
                    )
                    .feature(id),
                );
            }
        }
    }
    for child in &compound.shapes {
        let Some(mut current) = to_brep(child) else {
            let id = child.feature_id();
            return Some(
                crate::WorkerError::new(
                    "UNSUPPORTED_OPERATION",
                    format!(
                        "Feature `{id}` ({}) cannot be converted to a B-rep solid by the candidate kernel",
                        child.kind()
                    ),
                )
                .feature(id),
            );
        };
        let child_bounds = child.bounds();
        for (cut, cut_brep) in compound.cuts.iter().zip(&cut_breps) {
            let cut_bounds = cut.bounds();
            let overlaps = (0..3).all(|axis| {
                let lo = child_bounds.min[axis].max(cut_bounds.min[axis]);
                let hi = child_bounds.max[axis].min(cut_bounds.max[axis]);
                hi - lo > MATCH_TOLERANCE
            });
            if !overlaps {
                continue;
            }
            match crate::brep::brep_boolean_intermediate(
                &current,
                cut_brep,
                cadpad_kernel::boolean::BooleanOp::Cut,
                cut.feature_id(),
            ) {
                Ok(next) => current = next,
                Err(err) => return Some(err),
            }
        }
    }
    None
}

/// Apply each deferred cut only to the children it overlaps, keeping every
/// other child in its native form. Used when the compound as a whole has no
/// B-rep (a child without one, such as a thread, that no cut touches); the
/// result has no deferred cuts, so its display, exports and reported
/// topology all include them. A cut whose child cannot be cut is an error.
pub(crate) fn apply_compound_cuts_per_child(
    compound: &crate::compound::CompoundShape,
) -> Result<Shape, crate::WorkerError> {
    let mut children = Vec::with_capacity(compound.shapes.len());
    for child in &compound.shapes {
        let child_bounds = child.bounds();
        let mut current = child.clone();
        for cut in &compound.cuts {
            let cut_bounds = cut.bounds();
            let overlaps = (0..3).all(|axis| {
                let lo = child_bounds.min[axis].max(cut_bounds.min[axis]);
                let hi = child_bounds.max[axis].min(cut_bounds.max[axis]);
                hi - lo > MATCH_TOLERANCE
            });
            if overlaps {
                current = crate::brep::brep_boolean(
                    &current,
                    cut,
                    cadpad_kernel::boolean::BooleanOp::Cut,
                    cut.feature_id(),
                )?;
            }
        }
        children.push(current);
    }
    Ok(Shape::Compound(crate::compound::CompoundShape::new(children)))
}

fn build_compound_with_cuts(compound: &crate::compound::CompoundShape, feature_id: &str) -> Option<BrepShape> {
    if compound.shapes.is_empty() {
        return None;
    }
    // Tools are shared by every overlapping child. Convert them once, then
    // evaluate independent children in parallel without changing output order.
    let cut_breps = compound.cuts.iter().map(to_brep).collect::<Option<Vec<_>>>()?;
    let build_child = |child: &Shape| build_compound_child_with_cuts(child, &compound.cuts, &cut_breps);
    // Round-robin scheduling balances uneven curved cuts; eight workers bound
    // the number of heavyweight boolean pipelines alive at once.
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(8)
        .min(compound.shapes.len());
    let converted_children = if workers <= 1 || compound.cuts.is_empty() {
        compound.shapes.iter().map(build_child).collect::<Option<Vec<_>>>()?
    } else {
        let build_child_ref = &build_child;
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|worker| {
                    scope.spawn(move || {
                        compound
                            .shapes
                            .iter()
                            .enumerate()
                            .skip(worker)
                            .step_by(workers)
                            .map(|(index, child)| Some((index, build_child_ref(child)?)))
                            .collect::<Option<Vec<_>>>()
                    })
                })
                .collect();
            let mut results = Vec::with_capacity(compound.shapes.len());
            for handle in handles {
                results.extend(handle.join().expect("parallel compound boolean worker panicked")?);
            }
            results.sort_unstable_by_key(|(index, _)| *index);
            Some(results.into_iter().map(|(_, brep)| brep).collect::<Vec<_>>())
        })?
    };
    let mut topology = Topology::new();
    let mut roots = Vec::new();
    let mut roles = BTreeMap::new();
    for converted in &converted_children {
        let appended = topology.append(&converted.topology, converted.root);
        for (id, role_list) in face_role_map(converted) {
            roles.insert(
                Topology::append_offset(converted.root.id(), appended.id(), id),
                role_list,
            );
        }
        roots.push(appended);
    }
    let root = if roots.len() == 1 {
        roots[0]
    } else {
        topology.add_compound(&roots).ok()?
    };
    BrepShape::new_intermediate(feature_id, topology, root, roles).ok()
}

fn build_holed_box(holed: &crate::primitives::HoledBoxShape) -> Option<BrepShape> {
    let axis_idx = holed.hole.axis.index();
    let (base_pt, height, axis) = if holed.hole.through {
        let span = (holed.base.max[axis_idx] - holed.base.min[axis_idx]).abs().max(1.0) + 2.0;
        let mut start = holed.hole.at;
        start[axis_idx] = holed.base.min[axis_idx] - 1.0;
        (start, span, holed.hole.positive_axis())
    } else {
        let depth = holed.hole.depth?;
        (holed.hole.at, depth, holed.hole.axis)
    };
    let tool = CylinderShape::new(base_pt, holed.hole.radius, height, axis, &holed.hole.feature_id);
    let result = crate::brep::brep_boolean(
        &Shape::Box(holed.base.clone()),
        &crate::brep::machined_cut_tool(
            Shape::Cylinder(tool),
            &holed.hole.feature_id,
            &[("side", "wall")],
        ),
        cadpad_kernel::boolean::BooleanOp::Cut,
        &holed.hole.feature_id,
    )
    .ok()?;
    to_brep(&result)
}

/// Exact B-rep of a box with one counterbore, countersink or pocket: the same
/// cut made on the plain box, so later features can work on the solid.
fn build_feature_box(shape: &crate::features::FeatureBoxShape) -> Option<BrepShape> {
    use crate::features::FeatureBoxKind;
    let (kind, mut params) = match &shape.kind {
        FeatureBoxKind::Counterbore { radius, depth } => (
            "counterbore",
            serde_json::json!({"counterbore_diameter": radius * 2.0, "counterbore_depth": depth}),
        ),
        FeatureBoxKind::Countersink { radius, angle_degrees, .. } => (
            "countersink",
            serde_json::json!({"countersink_diameter": radius * 2.0, "angle": angle_degrees}),
        ),
        FeatureBoxKind::Pocket { size, at, depth } => (
            "pocket",
            serde_json::json!({"size": size, "at": at, "depth": depth}),
        ),
        FeatureBoxKind::Offset { .. } => return None,
    };
    if let Some(hole) = &shape.hole {
        params["diameter"] = serde_json::json!(hole.radius * 2.0);
        params["at"] = serde_json::json!(hole.at);
        params["axis"] = serde_json::json!(hole.axis.as_str());
    }
    let solid = crate::model::apply_machined_cut_brep(
        &Shape::Box(shape.base.clone()),
        kind,
        params.as_object()?,
        &shape.feature_id,
    )
    .ok()?;
    to_brep(&solid)
}

/// Exact B-rep of a threaded cylinder: the base cylinder, minus its bore,
/// with every helical groove cut away (or, for an additive thread, every
/// ridge fused on) as a polygon helix sweep. The analytic shape only keeps a
/// display tessellation, so this is what lets later booleans (chamfers,
/// heads, cross holes) operate on a threaded solid.
fn build_threaded_cylinder(threaded: &crate::thread::ThreadedCylinderShape) -> Option<BrepShape> {
    use cadpad_kernel::boolean::BooleanOp;
    let cylinder = &threaded.cylinder;
    let base_id = cylinder.feature_id.as_str();
    let thread_id = threaded.primary_feature_id.as_str();
    let mut current = to_brep(&Shape::Cylinder(cylinder.clone()))?;
    let tools = threaded
        .grooves
        .iter()
        .map(|groove| thread_groove_sweep(groove, cylinder.radius, threaded.bore, threaded.additive))
        .collect::<Option<Vec<_>>>()?;
    let op = if threaded.additive { BooleanOp::Fuse } else { BooleanOp::Cut };
    for tool in &tools {
        let tool = to_brep(&Shape::HelixSweep(tool.clone()))?;
        current = crate::brep::brep_boolean_intermediate(&current, &tool, op, thread_id).ok()?;
    }
    if let Some(bore) = threaded.bore {
        // Overshoot both caps so the bore never shares a plane with them.
        let direction = cylinder.axis.direction();
        let tool = CylinderShape::new(
            add3(cylinder.base, scale3(direction, -1.0)),
            bore,
            cylinder.height + 2.0,
            cylinder.axis,
            thread_id,
        );
        let tool = to_brep(&Shape::Cylinder(tool))?;
        current =
            crate::brep::brep_boolean_intermediate(&current, &tool, BooleanOp::Cut, thread_id)
                .ok()?;
    }
    // Faces of the base cylinder's side and of the bore also answer to the
    // thread feature's role, as the analytic shape publishes them.
    let base_side = format!("{base_id}/side");
    let thread_role = format!("{thread_id}/{}", threaded.role_name);
    let roles = current
        .face_roles
        .iter()
        .map(|names| {
            let mut names = names.clone();
            let threaded_face = names.iter().any(|name| {
                *name == base_side || name.starts_with(&format!("{thread_id}/"))
            });
            if threaded_face && !names.contains(&thread_role) {
                names.push(thread_role.clone());
            }
            names
        })
        .collect();
    Some(current.with_roles(roles))
}

/// The helix sweep of one thread groove. The profile is pushed slightly past
/// the surface it opens into (the cylinder wall for an outer groove, the bore
/// wall for an inner one, the core for an added ridge) so the boolean meets a
/// transverse intersection rather than two coincident cylindrical faces.
fn thread_groove_sweep(
    groove: &crate::thread::HelixGroove,
    radius: f64,
    bore: Option<f64>,
    additive: bool,
) -> Option<HelixSweepShape> {
    let mut polygon = groove.profile.clone().unwrap_or_else(|| {
        vec![
            [groove.x_min, groove.y_min],
            [groove.x_max, groove.y_min],
            [groove.x_max, groove.y_max],
            [groove.x_min, groove.y_max],
        ]
    });
    let width = (groove.x_max - groove.x_min).abs();
    let margin = (width * 0.05).clamp(1.0e-3, 0.05);
    let snap = 1.0e-6;
    let wall = radius - groove.path_radius;
    if additive {
        // The ridge floor sinks into the core.
        let floor = wall.min(groove.x_min);
        for point in &mut polygon {
            if point[0] <= floor + snap {
                point[0] -= margin;
            }
        }
    } else if groove.outer {
        for point in &mut polygon {
            if point[0] >= wall - snap {
                point[0] = point[0].max(wall) + margin;
            }
        }
    } else if let Some(bore) = bore {
        let wall = bore - groove.path_radius;
        for point in &mut polygon {
            if point[0] <= wall + snap {
                point[0] = point[0].min(wall) - margin;
            }
        }
    }
    HelixSweepShape::new_polygon(
        groove.center,
        groove.axis,
        groove.path_radius,
        groove.lead,
        groove.height,
        groove.handedness,
        groove.start_angle,
        polygon,
        &groove.feature_id,
    )
    .ok()
}

/// Convert a legacy shape to an exact kernel B-rep carrying the same face
/// roles, or `None` when any part is unsupported or its faces cannot be
/// matched uniquely to the kernel faces.
pub fn to_brep(shape: &Shape) -> Option<BrepShape> {
    if let Shape::Brep(brep) = shape {
        return Some((**brep).clone());
    }
    if let Shape::BooleanBox(boolean) = shape {
        return build_boolean_box(boolean);
    }
    if let Shape::BoxWithHoles(holed) = shape {
        return build_holed_box(holed);
    }
    if let Shape::FeatureBox(featured) = shape {
        return build_feature_box(featured);
    }
    if let Shape::ThreadedCylinder(threaded) = shape {
        return build_threaded_cylinder(threaded);
    }
    if let Shape::Loft(loft) = shape {
        return match loft.general() {
            Some(general) => {
                // Built with every facet's role; the role mapping is not reapplied.
                build_section_loft_brep(general, &loft.feature_id).map(|(brep, _)| brep)
            }
            None => build_circular_loft_brep(loft),
        };
    }
    if let Shape::Compound(compound) = shape {
        if !compound.cuts.is_empty() {
            return build_compound_with_cuts(compound, shape.feature_id());
        }
        if let Some((brep, mapping)) = convert_geometry(shape)
            && mapping.len() == shape.face_count()
        {
            return assign_roles(shape, brep, &mapping);
        }
        return build_compound_with_cuts(compound, shape.feature_id());
    }
    let (brep, mapping) = convert_geometry(shape)?;
    if mapping.len() != shape.face_count() {
        return None;
    }
    assign_roles(shape, brep, &mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::BoxShape;
    use crate::primitives::Axis;
    use crate::profile::Profile;
    use cadpad_kernel::validity::{signed_shell_volume, validate_topology_with_pcurves};
    use serde_json::json;

    #[test]
    fn both_cylinder_rims_preserve_caps_and_allow_a_through_bore() {
        for axis in [Axis::X, Axis::NegZ] {
            let origin = [3., 1., -2.];
            let base = CylinderShape::new(origin, 6., 12., axis, "base");
            let rounded = rounded_cylinder(&base, 1., "round").unwrap();
            assert_valid(&rounded);
            assert_eq!(rounded.face_count(), 5);
            let bore = Shape::Cylinder(CylinderShape::new(
                add3(origin, neg3(axis.direction())),
                3.,
                14.,
                axis,
                "bore",
            ));
            let cut = crate::brep::brep_boolean(
                &Shape::Brep(Box::new(rounded)),
                &bore,
                cadpad_kernel::boolean::BooleanOp::Cut,
                "cut",
            )
            .unwrap();
            // Integrate the square of the circular rim profile at each end.
            let expected = PI * (360. + 2. * (25. + 5. * PI / 2. + 2. / 3.) - 108.);
            assert!((cut.volume() - expected).abs() < 1e-5 * expected);
        }
    }

    fn assert_equivalent(source: &Shape, brep: &BrepShape) {
        assert_eq!(brep.face_count(), source.face_count(), "face count");
        for (role, index) in source.feature_roles() {
            let source_info = source.face_info(index);
            let matching = brep
                .feature_roles()
                .into_iter()
                .filter(|(name, _)| *name == role)
                .map(|(_, i)| brep.face_info(i))
                .collect::<Vec<_>>();
            assert!(!matching.is_empty(), "role {role} missing from brep");
            assert!(
                matching.iter().any(|kernel_info| {
                    kernel_info.type_code == source_info.type_code
                        && (kernel_info.area - source_info.area).abs()
                            <= 1.0e-6 * source_info.area.max(1.0)
                }),
                "no {role} face in brep matches area {}",
                source_info.area
            );
        }
        let mut source_types = source.face_types();
        let mut kernel_types = (0..brep.face_count())
            .map(|i| brep.face_info(i).type_code)
            .collect::<Vec<_>>();
        source_types.sort_unstable();
        kernel_types.sort_unstable();
        assert_eq!(source_types, kernel_types, "face types");
        assert!(
            (brep.volume() - source.volume()).abs() <= 1.0e-6 * source.volume().max(1.0),
            "volume {} vs {}",
            brep.volume(),
            source.volume()
        );
    }

    fn assert_valid(brep: &BrepShape) {
        validate_topology_with_pcurves(&brep.topology, &brep.topology.validity_pcurves())
            .expect("kernel topology must validate");
        let shells = brep
            .topology
            .ids_with_kind(cadpad_kernel::topology::ShapeKind::Shell);
        for shell in shells {
            let shape = KShape::new(shell, Orientation::Forward, Transform3::IDENTITY);
            assert!(signed_shell_volume(&brep.topology, shape) > 0.0);
        }
    }

    #[test]
    fn box_converts_with_roles() {
        let shape = Shape::Box(BoxShape {
            min: [0.0, 0.0, 0.0],
            max: [10.0, 20.0, 30.0],
            feature_id: "b1".to_owned(),
        });
        let brep = to_brep(&shape).expect("box converts");
        assert_valid(&brep);
        assert_equivalent(&shape, &brep);
    }

    #[test]
    fn cylinder_converts_with_roles() {
        let shape = Shape::Cylinder(CylinderShape::new(
            [1.0, 2.0, 3.0],
            4.0,
            9.0,
            Axis::Y,
            "c1",
        ));
        let brep = to_brep(&shape).expect("cylinder converts");
        assert_valid(&brep);
        assert_equivalent(&shape, &brep);
    }

    #[test]
    fn extrude_with_circular_hole_converts() {
        let profile = Profile::parse(
            &json!({
                "kind": "rectangle",
                "size": [20.0, 10.0],
                "holes": [{"kind": "circle", "diameter": 4.0, "center": [3.0, 0.0]}],
            }),
            "e1",
        )
        .expect("profile");
        for axis in [Axis::Z, Axis::NegZ, Axis::X, Axis::Y] {
            let shape = Shape::Extrude(ExtrudeShape::new(
                profile.clone(),
                [0.0, 0.0, 0.0],
                axis,
                6.0,
                false,
                "e1",
            ));
            let brep = to_brep(&shape).expect("extrude converts");
            assert_valid(&brep);
            assert_equivalent(&shape, &brep);
        }
    }

    #[test]
    fn sphere_and_truncated_cone_convert() {
        let sphere = Shape::Sphere(SphereShape::new([1.0, 2.0, 3.0], 5.0, "s1"));
        let brep = to_brep(&sphere).expect("sphere converts");
        assert_equivalent(&sphere, &brep);
        for (r0, r1) in [(2.0, 4.0), (4.0, 2.0), (3.0, 0.0), (0.0, 3.0)] {
            let cone = Shape::Cone(ConeShape::new([0.0; 3], r0, r1, 8.0, Axis::Z, "k1"));
            let brep = to_brep(&cone).expect("cone converts");
            assert_equivalent(&cone, &brep);
        }
    }

    #[test]
    fn transformed_and_compound_follow_their_parts() {
        let a = Shape::Box(BoxShape {
            min: [0.0; 3],
            max: [2.0, 3.0, 4.0],
            feature_id: "a".to_owned(),
        });
        let b = Shape::Cylinder(CylinderShape::new([10.0, 0.0, 0.0], 1.0, 5.0, Axis::Z, "b"));
        let compound = Shape::Compound(crate::compound::CompoundShape::new(vec![a, b]));
        let brep = to_brep(&compound).expect("compound converts");
        assert_eq!(brep.face_count(), compound.face_count());
        let moved = Shape::Transformed(Box::new(crate::transform::TransformedShape::wrap(
            compound,
            Mat3::from_euler_degrees([0.0, 0.0, 90.0]),
            [1.0, 2.0, 3.0],
        )));
        let brep = to_brep(&moved).expect("transformed compound converts");
        assert_eq!(brep.face_count(), moved.face_count());
        assert!((brep.volume() - moved.volume()).abs() < 1.0e-6 * moved.volume());
    }

    fn trapezoid_helix(axis: Axis, handed: f64, id: &str) -> Shape {
        Shape::HelixSweep(
            HelixSweepShape::new_polygon(
                [1.0, 2.0, 5.0],
                axis,
                2.87985,
                1.5,
                12.0,
                handed,
                0.3,
                vec![
                    [-0.05, -0.7116],
                    [1.02015, -0.09375],
                    [1.02015, 0.09375],
                    [-0.05, 0.7116],
                ],
                id,
            )
            .expect("polygon helix"),
        )
    }

    #[test]
    fn polygon_helix_sweep_converts_validates_and_keeps_roles() {
        for axis in [Axis::Z, Axis::X] {
            for handed in [1.0, -1.0] {
                let shape = trapezoid_helix(axis, handed, "thread");
                let brep = to_brep(&shape).expect("polygon helix converts");
                assert_valid(&brep);
                assert_eq!(brep.face_count(), shape.face_count());
                assert!(
                    (brep.volume() - shape.volume()).abs() <= 1.0e-3 * shape.volume(),
                    "volume {} vs {} ({axis:?}, {handed})",
                    brep.volume(),
                    shape.volume()
                );
                let roles = brep.feature_roles();
                for (role, index) in shape.feature_roles() {
                    assert!(
                        roles.iter().any(|(name, face)| *name == role && *face == index),
                        "role {role} should map to face {index}"
                    );
                }
            }
        }
    }

    /// Checks a converted polygon helix sweep against the Pappus-Guldin volume.
    ///
    /// The profile lies in the (radial, axial) meridian half-plane with x
    /// measured from `radius` outward, and the sweep is a screw motion of that
    /// plane about the axis. The axial translation does not change the swept
    /// volume, so V = area * 2*pi * (radius + centroid_x) * turns with
    /// turns = height / lead (the polygon is untrimmed and does not self-overlap
    /// because the lead exceeds the profile axial extent).
    fn check_helix_volume(
        axis: Axis,
        handed: f64,
        turns: f64,
        origin: [f64; 3],
        start_angle: f64,
    ) {
        let profile = vec![
            [-0.05, -0.7116],
            [1.02015, -0.09375],
            [1.02015, 0.09375],
            [-0.05, 0.7116],
        ];
        let radius = 2.87985;
        let lead = 1.5;
        let height = lead * turns;
        let edges = profile.len();
        let (mut twice_area, mut cx_sum) = (0.0_f64, 0.0_f64);
        for i in 0..edges {
            let a = profile[i];
            let b = profile[(i + 1) % edges];
            let cross = a[0] * b[1] - b[0] * a[1];
            twice_area += cross;
            cx_sum += (a[0] + b[0]) * cross;
        }
        let area = twice_area.abs() / 2.0;
        let centroid_x = cx_sum / (3.0 * twice_area);
        let expected = area * std::f64::consts::TAU * (radius + centroid_x) * turns;
        let shape = Shape::HelixSweep(
            HelixSweepShape::new_polygon(
                origin,
                axis,
                radius,
                lead,
                height,
                handed,
                start_angle,
                profile,
                "thread",
            )
            .expect("polygon helix"),
        );
        let brep = to_brep(&shape).expect("polygon helix converts");
        assert_eq!(brep.face_count(), edges + 2);
        assert_valid(&brep);
        let props = brep.mass_properties();
        assert!(
            (props.volume - expected).abs() <= 1.0e-6 * expected,
            "volume {} vs {expected} ({turns} turns, {axis:?})",
            props.volume
        );
        assert!(
            (brep.volume() - expected).abs() <= 1.0e-6 * expected,
            "brep.volume {} vs {expected}",
            brep.volume()
        );
        // Whole turns: the radial first moment integrates to zero and the
        // axial centroid is the path midpoint (profile is symmetric in y here
        // because its axial centroid is zero). Fractional turns skip the
        // radial check.
        let c = props.centroid;
        let axial = match axis {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
            _ => unreachable!("only positive axes are tested"),
        };
        if (turns - turns.round()).abs() < 1.0e-12 {
            for k in 0..3 {
                if k != axial {
                    assert!(
                        (c[k] - origin[k]).abs() <= 1.0e-6 * radius,
                        "radial centroid {} off axis (component {k})",
                        c[k] - origin[k]
                    );
                }
            }
            assert!(
                (c[axial] - (origin[axial] + height / 2.0)).abs() <= 1.0e-6 * height,
                "axial centroid {} vs {}",
                c[axial],
                origin[axial] + height / 2.0
            );
        }
        // Inertia is deliberately not asserted: a helix is not axisymmetric,
        // so the transverse moments are not exactly equal.
    }

    #[test]
    fn long_polygon_helix_volume_matches_pappus_72_turns() {
        check_helix_volume(Axis::Z, 1.0, 72.0, [0.0; 3], 0.0);
    }

    #[test]
    fn fractional_polygon_helix_volume_matches_pappus_72_25_turns() {
        check_helix_volume(Axis::X, -1.0, 72.25, [1.5, -2.0, 3.0], 0.7);
    }

    #[test]
    fn polygon_helix_volume_matches_pappus_8_5_turns_y() {
        check_helix_volume(Axis::Y, 1.0, 8.5, [0.0; 3], 0.0);
    }

    #[test]
    fn compound_with_polygon_helix_converts() {
        let core = Shape::Cylinder(CylinderShape::new(
            [1.0, 2.0, 0.0],
            2.0,
            20.0,
            Axis::Z,
            "core",
        ));
        let ridge = trapezoid_helix(Axis::Z, 1.0, "ridge");
        let expected = core.volume() + ridge.volume();
        let compound = Shape::Compound(crate::compound::CompoundShape::new(vec![core, ridge]));
        let brep = to_brep(&compound).expect("compound with helix converts");
        assert_eq!(brep.face_count(), compound.face_count());
        assert!(
            (brep.volume() - expected).abs() <= 1.0e-3 * expected,
            "volume {} vs {expected}",
            brep.volume()
        );
    }

    #[test]
    fn unsupported_shapes_return_none() {
        // A cone with equal radii is a cylinder; the cone recipe refuses it.
        let degenerate = Shape::Cone(ConeShape::new([0.0; 3], 2.0, 2.0, 5.0, Axis::Z, "k"));
        assert!(to_brep(&degenerate).is_none());
    }

    #[test]
    fn boolean_box_converts_to_brep() {
        let base = BoxShape {
            min: [0.0, 0.0, 0.0],
            max: [10.0, 10.0, 10.0],
            feature_id: "base".to_owned(),
        };
        let tool = BoxShape {
            min: [5.0, 5.0, 0.0],
            max: [12.0, 12.0, 10.0],
            feature_id: "cut".to_owned(),
        };
        let bool_box = crate::booleans::BooleanBoxShape::from_box(&base)
            .apply(&tool, "cut", "cut")
            .expect("boolean box cut");
        let shape = Shape::BooleanBox(bool_box);
        let brep = to_brep(&shape).expect("boolean box converts to brep");
        assert_valid(&brep);
        assert!(
            (brep.volume() - shape.volume()).abs() <= 1.0e-5 * shape.volume(),
            "volume {} vs {}",
            brep.volume(),
            shape.volume()
        );
    }

    fn revolve(profile: serde_json::Value, at: [f64; 3], axis: Axis) -> Shape {
        let profile = Profile::parse(&profile, "rev").expect("profile");
        Shape::Revolve(RevolveShape::new(profile, at, axis, "rev").expect("revolve"))
    }

    fn revolve_profiles() -> Vec<serde_json::Value> {
        let quarter = (PI / 8.0).tan();
        vec![
            // Stepped post: narrowing cone, cylinder, torus fillet, end disks.
            json!({"kind": "polygon",
                   "points": [[0., 0.], [8., 0.], [6., 3.], [6., 8.], [4., 10.], [0., 10.]],
                   "bulges": [0., 0., 0., quarter, 0., 0.]}),
            // Washer: annuli, widening cone, inner (reversed) cylinder.
            json!({"kind": "polygon", "points": [[2., 0.], [5., 0.], [7., 4.], [2., 4.]]}),
            // Dome: cylinder capped by a hemisphere with a pole.
            json!({"kind": "polygon",
                   "points": [[0., 0.], [5., 0.], [5., 6.], [0., 11.]],
                   "bulges": [0., 0., -quarter, 0.]}),
            // Pointed cone.
            json!({"kind": "polygon", "points": [[0., 0.], [4., 0.], [0., 6.]]}),
            // Full torus ring.
            json!({"kind": "circle", "diameter": 2.0, "center": [5.0, 0.0]}),
            // Hollow ring with a toroidal void.
            json!({"kind": "rectangle", "size": [6.0, 10.0], "center": [5.0, 5.0],
                   "holes": [{"kind": "circle", "diameter": 2.0, "center": [5.0, 5.0]}]}),
        ]
    }

    #[test]
    fn revolves_convert_exactly_with_roles() {
        for (index, profile) in revolve_profiles().into_iter().enumerate() {
            for axis in [Axis::Z, Axis::NegY, Axis::X] {
                let shape = revolve(profile.clone(), [1.0, -2.0, 3.0], axis);
                let brep = to_brep(&shape)
                    .unwrap_or_else(|| panic!("profile {index} about {axis:?} must convert"));
                // Pole faces (profiles 2 and 3) follow `build_sphere` and
                // `build_cone`, which the strict validator does not accept.
                if index == 5 {
                    // The void shell is inward facing: negative signed volume.
                    validate_topology_with_pcurves(&brep.topology, &brep.topology.validity_pcurves())
                        .expect("kernel topology must validate");
                } else if ![2, 3].contains(&index) {
                    assert_valid(&brep);
                }
                let expected = shape.volume();
                assert!(
                    (brep.volume() - expected).abs() <= 1.0e-6 * expected,
                    "profile {index} about {axis:?}: volume {} vs {expected}",
                    brep.volume()
                );
                let roles: Vec<String> =
                    brep.feature_roles().into_iter().map(|(name, _)| name).collect();
                assert!(roles.iter().any(|name| name == "rev/side"), "{roles:?}");
            }
        }
    }

    #[test]
    fn revolves_take_an_axial_bore() {
        // (profile, height swept along the axis)
        for (profile, height) in [(0usize, 10.0), (2, 11.0), (3, 6.0)] {
            for axis in [Axis::Z, Axis::NegX] {
                let at = [2.0, 1.0, -4.0];
                let part = revolve(revolve_profiles()[profile].clone(), at, axis);
                let d = axis.direction();
                let bore = Shape::Cylinder(CylinderShape::new(
                    add3(at, neg3(d)),
                    1.0,
                    height + 2.0,
                    axis,
                    "bore",
                ));
                let cut = crate::brep::brep_boolean(
                    &part,
                    &bore,
                    cadpad_kernel::boolean::BooleanOp::Cut,
                    "feat:post_bore",
                )
                .unwrap_or_else(|error| panic!("profile {profile} about {axis:?}: {error:?}"));
                let removed = part.volume() - cut.volume();
                // A 1 mm bore through the full axial length; the dome and
                // the cone lose less where they narrow at the tip (the cone
                // exactly 5*pi: a 4.5 mm cylinder plus a 1.5 mm tip cone).
                let full = PI * height;
                assert!(
                    removed <= full * (1.0 + 1.0e-6) && removed >= 0.8 * full,
                    "profile {profile} about {axis:?}: removed {removed} of at most {full}"
                );
                let exact = match profile {
                    0 => Some(full),
                    3 => Some(5.0 * PI),
                    _ => None,
                };
                if let Some(exact) = exact {
                    assert!((removed - exact).abs() <= 1.0e-6 * exact, "{removed} vs {exact}");
                }
            }
        }
    }
}
