//! Trimmed B-rep tessellation: boxes, cylinders (seam), spheres (seam and
//! poles), plates with cylindrical through-holes and torus patches.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use cadpad_kernel::brep_mesh::{mesh_topology, sample_edge, BrepMeshError, TopologyMesh};
use cadpad_kernel::curves::Circle;
use cadpad_kernel::geom::{curve_handle, surface_handle, CurveGeom, SurfaceGeom};
use cadpad_kernel::math::{Direction3, Point2, Point3, Transform3, Vector3};
use cadpad_kernel::meshing::{Deflection, Mesh};
use cadpad_kernel::surfaces::{Cylinder, ParameterCurve, Plane, Sphere, Torus};
use cadpad_kernel::topology::{Orientation, Shape, SurfaceHandle, Topology};

const ANGULAR: f64 = 0.5;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dir(x: f64, y: f64, z: f64) -> Direction3 {
    Vector3::new(x, y, z).normalize().expect("direction")
}

fn pt(x: f64, y: f64, z: f64) -> Point3 {
    Point3::new(x, y, z)
}

fn motion() -> Transform3 {
    let rotation = Transform3::from_axis_angle(dir(1.0, 2.0, 3.0), 37.0_f64.to_radians());
    Transform3::from_translation(Vector3::new(1.0e4, -1.0e4, 1.0e4)).compose(rotation)
}

fn plane_handle(origin: Point3, normal: Direction3, x_axis: Direction3) -> SurfaceHandle {
    surface_handle(SurfaceGeom::Plane(
        Plane::with_x_axis(origin, normal, x_axis).expect("plane"),
    ))
}

fn circle_edge(
    topology: &mut Topology,
    center: Point3,
    normal: Direction3,
    x_axis: Direction3,
    radius: f64,
    vertex: Shape,
) -> Shape {
    let circle = Circle::with_x_axis(center, normal, x_axis, radius).expect("circle");
    topology
        .add_edge(
            curve_handle(CurveGeom::Circle(circle)),
            (0.0, TAU),
            vertex,
            vertex,
        )
        .expect("circle edge")
}

/// Signed volume of a closed triangle mesh (positive when wound outward).
fn volume(mesh: &Mesh) -> f64 {
    let origin = mesh.vertices[0];
    let mut total = 0.0;
    for triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize] - origin;
        let b = mesh.vertices[triangle[1] as usize] - origin;
        let c = mesh.vertices[triangle[2] as usize] - origin;
        total += a.dot(b.cross(c)) / 6.0;
    }
    total
}

fn area(mesh: &Mesh) -> f64 {
    let mut total = 0.0;
    for triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        total += 0.5 * (b - a).cross(c - a).length();
    }
    total
}

fn assert_watertight(tm: &TopologyMesh, label: &str) {
    let check = tm.mesh.watertight_check();
    assert_eq!(
        (
            check.boundary_edges,
            check.non_manifold_edges,
            check.inconsistent_edges
        ),
        (0, 0, 0),
        "{label}: mesh is not watertight: {check:?}"
    );
}

/// Largest `|dist(p)|` over the centroid, edge midpoints and circumcenter of
/// every triangle of `face_index`.
fn max_chordal(tm: &TopologyMesh, face_index: usize, dist: &dyn Fn(Point3) -> f64) -> f64 {
    let mesh = &tm.mesh;
    let mut worst = 0.0f64;
    for (t, triangle) in mesh.triangles.iter().enumerate() {
        if mesh.face_ids[t] as usize != face_index {
            continue;
        }
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let mix = |w: [f64; 3]| {
            (a.to_vector() * w[0] + b.to_vector() * w[1] + c.to_vector() * w[2]).to_point()
        };
        let third = 1.0 / 3.0;
        let mut samples = vec![
            [third, third, third],
            [0.5, 0.5, 0.0],
            [0.0, 0.5, 0.5],
            [0.5, 0.0, 0.5],
        ];
        let la = (b - c).length_squared();
        let lb = (c - a).length_squared();
        let lc = (a - b).length_squared();
        let (wa, wb, wc) = (la * (lb + lc - la), lb * (lc + la - lb), lc * (la + lb - lc));
        let total = wa + wb + wc;
        if total > 0.0 && wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
            samples.push([wa / total, wb / total, wc / total]);
        }
        for w in samples {
            worst = worst.max(dist(mix(w)).abs());
        }
    }
    worst
}

fn face_position(tm: &TopologyMesh, face: Shape) -> usize {
    tm.faces
        .iter()
        .position(|id| *id == face.id())
        .expect("face in mesh")
}

fn assert_rigid_and_deterministic(
    topology: &Topology,
    root: Shape,
    deflection: Deflection,
    label: &str,
) {
    let first = mesh_topology(topology, root, deflection).expect("mesh");
    let second = mesh_topology(topology, root, deflection).expect("mesh again");
    assert_eq!(first, second, "{label}: repeated meshing differs");
    let moved = mesh_topology(topology, root.transformed(motion()), deflection).expect("moved mesh");
    assert_eq!(
        first.mesh.triangles.len(),
        moved.mesh.triangles.len(),
        "{label}: rigid motion changed the triangle count"
    );
    assert_eq!(first.faces, moved.faces);
    assert_eq!(first.edges, moved.edges);
    assert_watertight_if_closed(&moved, label);
}

fn assert_watertight_if_closed(tm: &TopologyMesh, label: &str) {
    // Only called for closed solids.
    assert_watertight(tm, label);
}

// ---------------------------------------------------------------------------
// Box
// ---------------------------------------------------------------------------

/// Outward normal and corner cycle per box face. Corner `k` has bits
/// `(x, y, z) = (k & 1, (k >> 1) & 1, (k >> 2) & 1)`.
const BOX_FACES: [([f64; 3], [usize; 4]); 6] = [
    ([0.0, 0.0, -1.0], [0, 2, 3, 1]),
    ([0.0, 0.0, 1.0], [4, 5, 7, 6]),
    ([0.0, -1.0, 0.0], [0, 1, 5, 4]),
    ([0.0, 1.0, 0.0], [2, 6, 7, 3]),
    ([-1.0, 0.0, 0.0], [0, 4, 6, 2]),
    ([1.0, 0.0, 0.0], [1, 3, 7, 5]),
];

#[derive(Default)]
struct EdgeBook {
    edges: Vec<(usize, usize, Shape)>,
}

impl EdgeBook {
    fn edge(&mut self, topology: &mut Topology, verts: &[Shape], a: usize, b: usize) -> Shape {
        let existing = self
            .edges
            .iter()
            .find(|(x, y, _)| (*x == a && *y == b) || (*x == b && *y == a))
            .copied();
        if let Some((x, _, edge)) = existing {
            return if x == a { edge } else { edge.reversed() };
        }
        let edge = topology
            .add_line_edge(verts[a], verts[b])
            .expect("line edge");
        self.edges.push((a, b, edge));
        edge
    }
}

struct BoxParts {
    verts: Vec<Shape>,
    pos: Vec<Point3>,
    book: EdgeBook,
}

fn box_parts(topology: &mut Topology, min: Point3, max: Point3) -> BoxParts {
    let mut verts = Vec::new();
    let mut pos = Vec::new();
    for k in 0..8usize {
        let p = pt(
            if k & 1 == 0 { min.x } else { max.x },
            if k & 2 == 0 { min.y } else { max.y },
            if k & 4 == 0 { min.z } else { max.z },
        );
        pos.push(p);
        verts.push(topology.add_vertex(p));
    }
    BoxParts {
        verts,
        pos,
        book: EdgeBook::default(),
    }
}

fn box_face(
    topology: &mut Topology,
    parts: &mut BoxParts,
    face_index: usize,
    holes: &[Shape],
) -> Shape {
    let (normal, cycle) = BOX_FACES[face_index];
    let edges: Vec<Shape> = (0..4)
        .map(|k| {
            parts
                .book
                .edge(topology, &parts.verts, cycle[k], cycle[(k + 1) % 4])
        })
        .collect();
    let wire = topology.add_wire(&edges).expect("box wire");
    let origin = parts.pos[cycle[0]];
    let x_axis = (parts.pos[cycle[1]] - origin).normalize().expect("x axis");
    let surface = plane_handle(origin, dir(normal[0], normal[1], normal[2]), x_axis);
    topology
        .add_face(Some(surface), wire, holes)
        .expect("box face")
}

fn make_box(a: f64, b: f64, c: f64) -> (Topology, Shape) {
    let mut topology = Topology::new();
    let mut parts = box_parts(&mut topology, pt(0.0, 0.0, 0.0), pt(a, b, c));
    let faces: Vec<Shape> = (0..6)
        .map(|i| box_face(&mut topology, &mut parts, i, &[]))
        .collect();
    let shell = topology.add_shell(&faces).expect("shell");
    let solid = topology.add_solid(&[shell]).expect("solid");
    (topology, solid)
}

#[test]
fn box_has_twelve_triangles_at_any_deflection() {
    let (topology, solid) = make_box(4.0, 3.0, 2.0);
    for linear in [10.0, 0.1, 0.001] {
        let deflection = Deflection::new(linear, ANGULAR);
        let tm = mesh_topology(&topology, solid, deflection).expect("mesh");
        assert_eq!(tm.mesh.triangles.len(), 12, "linear {linear}");
        assert_eq!(tm.faces.len(), 6);
        assert_eq!(tm.edges.len(), 12);
        assert_eq!(tm.mesh.vertices.len(), 8);
        assert_eq!(tm.mesh.normals.len(), tm.mesh.vertices.len());
        assert_eq!(tm.mesh.face_ids.len(), 12);
        assert_watertight(&tm, "box");
        let v = volume(&tm.mesh);
        assert!((v - 24.0).abs() < 1.0e-9, "volume {v}");
        assert!((area(&tm.mesh) - 52.0).abs() < 1.0e-9);
        for index in 0..tm.edges.len() {
            let polyline = tm.mesh.edge_polylines.get(&(index as u32)).expect("polyline");
            assert_eq!(polyline.len(), 2);
        }
        assert_rigid_and_deterministic(&topology, solid, deflection, "box");
    }
}

#[test]
fn polygon_faces_without_typed_geometry_mesh_as_planar() {
    // `add_polygon_face` builds PlanarSurface handles (no typed geometry) and
    // unshared edges; the shared vertex pool still welds the solid shut.
    let mut topology = Topology::new();
    let mut faces = Vec::new();
    let corner = |k: usize| {
        pt(
            if k & 1 == 0 { 0.0 } else { 2.0 },
            if k & 2 == 0 { 0.0 } else { 3.0 },
            if k & 4 == 0 { 0.0 } else { 5.0 },
        )
    };
    for (normal, cycle) in BOX_FACES {
        let mut points: Vec<Point3> = cycle.iter().map(|&k| corner(k)).collect();
        let outward = Vector3::new(normal[0], normal[1], normal[2]);
        let mut newell = Vector3::ZERO;
        for i in 0..points.len() {
            let p = points[i].to_vector();
            let q = points[(i + 1) % points.len()].to_vector();
            newell += p.cross(q);
        }
        if newell.dot(outward) < 0.0 {
            points.reverse();
        }
        faces.push(topology.add_polygon_face(&points).expect("polygon face"));
    }
    let shell = topology.add_shell(&faces).expect("shell");
    let solid = topology.add_solid(&[shell]).expect("solid");
    let tm = mesh_topology(&topology, solid, Deflection::new(0.1, ANGULAR)).expect("mesh");
    assert_eq!(tm.mesh.triangles.len(), 12);
    assert_watertight(&tm, "polygon box");
    assert!((volume(&tm.mesh) - 30.0).abs() < 1.0e-9);
}

// ---------------------------------------------------------------------------
// Cylinder
// ---------------------------------------------------------------------------

struct CylinderSolid {
    topology: Topology,
    root: Shape,
    wall: Shape,
    bottom: Shape,
    seam: Shape,
}

fn make_cylinder(radius: f64, height: f64, with_pcurves: bool) -> CylinderSolid {
    let mut topology = Topology::new();
    let x = dir(1.0, 0.0, 0.0);
    let z = dir(0.0, 0.0, 1.0);
    let vb = topology.add_vertex(pt(radius, 0.0, 0.0));
    let vt = topology.add_vertex(pt(radius, 0.0, height));
    let bottom = circle_edge(&mut topology, pt(0.0, 0.0, 0.0), z, x, radius, vb);
    let top = circle_edge(&mut topology, pt(0.0, 0.0, height), z, x, radius, vt);
    let seam = topology.add_line_edge(vb, vt).expect("seam");
    let wall_surface = Cylinder::with_x_axis(pt(0.0, 0.0, 0.0), z, x, radius).expect("cylinder");
    let wall_wire = topology
        .add_wire(&[bottom, seam, top.reversed(), seam.reversed()])
        .expect("wall wire");
    let wall = topology
        .add_face(
            Some(surface_handle(SurfaceGeom::Cylinder(wall_surface))),
            wall_wire,
            &[],
        )
        .expect("wall");
    let bottom_wire = topology.add_wire(&[bottom]).expect("bottom wire");
    let bottom_face = topology
        .add_face(
            Some(plane_handle(pt(0.0, 0.0, 0.0), dir(0.0, 0.0, -1.0), x)),
            bottom_wire,
            &[],
        )
        .expect("bottom");
    let top_wire = topology.add_wire(&[top]).expect("top wire");
    let top_face = topology
        .add_face(
            Some(plane_handle(pt(0.0, 0.0, height), z, x)),
            top_wire,
            &[],
        )
        .expect("top");
    if with_pcurves {
        let line = |a: (f64, f64), b: (f64, f64)| {
            ParameterCurve::line(Point2::new(a.0, a.1), Point2::new(b.0, b.1))
        };
        topology
            .attach_pcurve(wall.id(), bottom.id(), line((0.0, 0.0), (TAU, 0.0)))
            .expect("pcurve");
        topology
            .attach_pcurve(wall.id(), top.id(), line((0.0, height), (TAU, height)))
            .expect("pcurve");
        topology
            .attach_oriented_pcurve(
                wall.id(),
                seam.id(),
                Orientation::Forward,
                line((TAU, 0.0), (TAU, height)),
            )
            .expect("pcurve");
        topology
            .attach_oriented_pcurve(
                wall.id(),
                seam.id(),
                Orientation::Reversed,
                line((0.0, 0.0), (0.0, height)),
            )
            .expect("pcurve");
    }
    let shell = topology
        .add_shell(&[wall, bottom_face, top_face])
        .expect("shell");
    let root = topology.add_solid(&[shell]).expect("solid");
    CylinderSolid {
        topology,
        root,
        wall,
        bottom,
        seam,
    }
}

fn check_cylinder(solid: &CylinderSolid, radius: f64, height: f64, linear: f64, label: &str) {
    let deflection = Deflection::new(linear, ANGULAR);
    let tm = mesh_topology(&solid.topology, solid.root, deflection).expect("mesh");
    assert_watertight(&tm, label);

    // Edge sample count honours the chordal bound: R (1 - cos(pi / n)) <= delta.
    let bottom_index = tm
        .edges
        .iter()
        .position(|id| *id == solid.bottom.id())
        .expect("bottom edge");
    let polyline = tm
        .mesh
        .edge_polylines
        .get(&(bottom_index as u32))
        .expect("bottom polyline");
    let segments = polyline.len() - 1;
    assert!(segments >= 3);
    assert!(
        radius * (1.0 - (PI / segments as f64).cos()) <= linear,
        "{label}: {segments} segments exceed the chordal bound"
    );

    // Every wall triangle stays within the chordal bound of the cylinder.
    let wall_index = face_position(&tm, solid.wall);
    let worst = max_chordal(&tm, wall_index, &|p| (p.x.hypot(p.y)) - radius);
    assert!(
        worst <= linear * (1.0 + 1.0e-6) + 1.0e-9,
        "{label}: chordal error {worst} > {linear}"
    );

    // Inscribed volume is bounded by the true volume.
    let exact = PI * radius * radius * height;
    let v = volume(&tm.mesh);
    assert!(v <= exact * (1.0 + 1.0e-9), "{label}: volume {v} > {exact}");
    assert!(
        v >= exact * (1.0 - 2.0 * linear / radius),
        "{label}: volume {v} too small"
    );

    // The seam sample matches the display edge sampler.
    let seam_index = tm
        .edges
        .iter()
        .position(|id| *id == solid.seam.id())
        .expect("seam edge");
    let mesh_points = tm.mesh.edge_points(seam_index as u32).expect("seam points");
    let direct = sample_edge(&solid.topology, solid.seam, deflection);
    assert_eq!(mesh_points.len(), direct.len());
    for (a, b) in mesh_points.iter().zip(&direct) {
        assert!(a.distance(*b) < 1.0e-9);
    }

    assert_rigid_and_deterministic(&solid.topology, solid.root, deflection, label);
}

#[test]
fn closed_cylinder_with_seam() {
    let solid = make_cylinder(10.0, 20.0, false);
    for linear in [1.0, 0.1, 0.01] {
        check_cylinder(&solid, 10.0, 20.0, linear, "cylinder");
    }
}

#[test]
fn closed_cylinder_with_pcurves() {
    let solid = make_cylinder(10.0, 20.0, true);
    for linear in [1.0, 0.1] {
        check_cylinder(&solid, 10.0, 20.0, linear, "cylinder with pcurves");
    }
}

#[test]
fn short_wide_cylinder() {
    let solid = make_cylinder(10.0, 0.5, false);
    check_cylinder(&solid, 10.0, 0.5, 0.05, "short cylinder");
}

// ---------------------------------------------------------------------------
// Sphere (seam and poles)
// ---------------------------------------------------------------------------

fn make_sphere(radius: f64) -> (Topology, Shape, Shape) {
    let mut topology = Topology::new();
    let south = topology.add_vertex(pt(0.0, 0.0, -radius));
    let north = topology.add_vertex(pt(0.0, 0.0, radius));
    // Meridian at u = 0: center + R (cos t X + sin t Z), t in [-pi/2, pi/2].
    let meridian = Circle::with_x_axis(
        pt(0.0, 0.0, 0.0),
        dir(0.0, -1.0, 0.0),
        dir(1.0, 0.0, 0.0),
        radius,
    )
    .expect("meridian");
    let arc = meridian.arc(-FRAC_PI_2, PI);
    let seam = topology
        .add_edge(
            curve_handle(CurveGeom::Arc(arc)),
            (-FRAC_PI_2, FRAC_PI_2),
            south,
            north,
        )
        .expect("seam");
    let wire = topology
        .add_wire(&[seam, seam.reversed()])
        .expect("sphere wire");
    let sphere = Sphere::with_x_axis(
        pt(0.0, 0.0, 0.0),
        dir(0.0, 0.0, 1.0),
        dir(1.0, 0.0, 0.0),
        radius,
    )
    .expect("sphere");
    let face = topology
        .add_face(Some(surface_handle(SurfaceGeom::Sphere(sphere))), wire, &[])
        .expect("sphere face");
    let shell = topology.add_shell(&[face]).expect("shell");
    let solid = topology.add_solid(&[shell]).expect("solid");
    (topology, solid, face)
}

#[test]
fn sphere_with_seam_and_poles() {
    let radius = 10.0;
    let (topology, solid, face) = make_sphere(radius);
    let exact = 4.0 / 3.0 * PI * radius * radius * radius;
    for linear in [1.0, 0.2, 0.05] {
        let deflection = Deflection::new(linear, ANGULAR);
        let tm = mesh_topology(&topology, solid, deflection).expect("mesh");
        assert_watertight(&tm, "sphere");
        let worst = max_chordal(&tm, face_position(&tm, face), &|p| {
            (p - pt(0.0, 0.0, 0.0)).length() - radius
        });
        assert!(
            worst <= linear * (1.0 + 1.0e-6) + 1.0e-9,
            "chordal error {worst} > {linear}"
        );
        let v = volume(&tm.mesh);
        let lower = exact * (1.0 - linear / radius).powi(3);
        assert!(v <= exact * (1.0 + 1.0e-9), "volume {v} > {exact}");
        assert!(v >= lower, "volume {v} < {lower}");
        assert_rigid_and_deterministic(&topology, solid, deflection, "sphere");
    }
}

// ---------------------------------------------------------------------------
// Plate with a cylindrical through-hole
// ---------------------------------------------------------------------------

struct Plate {
    topology: Topology,
    root: Shape,
    wall: Shape,
}

const PLATE_HALF: f64 = 20.0;
const PLATE_THICKNESS: f64 = 6.0;
const HOLE_RADIUS: f64 = 5.0;

fn make_plate() -> Plate {
    let mut topology = Topology::new();
    let mut parts = box_parts(
        &mut topology,
        pt(-PLATE_HALF, -PLATE_HALF, 0.0),
        pt(PLATE_HALF, PLATE_HALF, PLATE_THICKNESS),
    );
    let x = dir(1.0, 0.0, 0.0);
    let z = dir(0.0, 0.0, 1.0);
    let vb = topology.add_vertex(pt(HOLE_RADIUS, 0.0, 0.0));
    let vt = topology.add_vertex(pt(HOLE_RADIUS, 0.0, PLATE_THICKNESS));
    let hole_bottom = circle_edge(&mut topology, pt(0.0, 0.0, 0.0), z, x, HOLE_RADIUS, vb);
    let hole_top = circle_edge(
        &mut topology,
        pt(0.0, 0.0, PLATE_THICKNESS),
        z,
        x,
        HOLE_RADIUS,
        vt,
    );
    let seam = topology.add_line_edge(vb, vt).expect("hole seam");
    let bottom_hole = topology.add_wire(&[hole_bottom]).expect("hole wire");
    let top_hole = topology.add_wire(&[hole_top]).expect("hole wire");

    let mut faces = Vec::new();
    for index in 0..6 {
        let holes: Vec<Shape> = match index {
            0 => vec![bottom_hole],
            1 => vec![top_hole],
            _ => Vec::new(),
        };
        faces.push(box_face(&mut topology, &mut parts, index, &holes));
    }
    let wall_wire = topology
        .add_wire(&[hole_bottom, seam, hole_top.reversed(), seam.reversed()])
        .expect("hole wall wire");
    let cylinder = Cylinder::with_x_axis(pt(0.0, 0.0, 0.0), z, x, HOLE_RADIUS).expect("cylinder");
    let wall = topology
        .add_face(
            Some(surface_handle(SurfaceGeom::Cylinder(cylinder))),
            wall_wire,
            &[],
        )
        .expect("hole wall");
    // The hole wall's material lies outside the cylinder: reversed face.
    faces.push(wall.reversed());
    let shell = topology.add_shell(&faces).expect("shell");
    let root = topology.add_solid(&[shell]).expect("solid");
    Plate {
        topology,
        root,
        wall,
    }
}

#[test]
fn plate_with_cylindrical_through_hole() {
    let plate = make_plate();
    let side = 2.0 * PLATE_HALF;
    let exact = side * side * PLATE_THICKNESS - PI * HOLE_RADIUS * HOLE_RADIUS * PLATE_THICKNESS;
    for linear in [0.5, 0.05, 0.005] {
        let deflection = Deflection::new(linear, ANGULAR);
        let tm = mesh_topology(&plate.topology, plate.root, deflection).expect("mesh");
        assert_watertight(&tm, "plate");
        let wall_index = face_position(&tm, plate.wall);
        let worst = max_chordal(&tm, wall_index, &|p| p.x.hypot(p.y) - HOLE_RADIUS);
        assert!(
            worst <= linear * (1.0 + 1.0e-6) + 1.0e-9,
            "chordal error {worst} > {linear}"
        );
        let v = volume(&tm.mesh);
        assert!(v >= exact * (1.0 - 1.0e-9), "volume {v} < {exact}");
        let slack = 2.0 * linear * TAU * HOLE_RADIUS * PLATE_THICKNESS;
        assert!(v <= exact + slack, "volume {v} > {}", exact + slack);
        // Hole wall triangles face the axis: reversed face flips the winding.
        for (t, triangle) in tm.mesh.triangles.iter().enumerate() {
            if tm.mesh.face_ids[t] as usize != wall_index {
                continue;
            }
            let a = tm.mesh.vertices[triangle[0] as usize];
            let normal = tm.mesh.triangle_normal(t).expect("normal");
            let radial = Vector3::new(a.x, a.y, 0.0);
            assert!(normal.dot(radial) < 0.0, "hole wall normal points outward");
        }
        assert_rigid_and_deterministic(&plate.topology, plate.root, deflection, "plate");
    }
}

// ---------------------------------------------------------------------------
// Torus patch
// ---------------------------------------------------------------------------

#[test]
fn torus_patch() {
    let major = 5.0;
    let minor = 1.0;
    let mut topology = Topology::new();
    let x = dir(1.0, 0.0, 0.0);
    let y = dir(0.0, 1.0, 0.0);
    let z = dir(0.0, 0.0, 1.0);
    let p00 = topology.add_vertex(pt(major + minor, 0.0, 0.0));
    let p10 = topology.add_vertex(pt(0.0, major + minor, 0.0));
    let p11 = topology.add_vertex(pt(0.0, major, minor));
    let p01 = topology.add_vertex(pt(major, 0.0, minor));
    let arc_edge = |topology: &mut Topology, circle: Circle, from: Shape, to: Shape| {
        topology
            .add_edge(
                curve_handle(CurveGeom::Arc(circle.arc(0.0, FRAC_PI_2))),
                (0.0, FRAC_PI_2),
                from,
                to,
            )
            .expect("arc edge")
    };
    // v = 0: outer equator, u from 0 to pi/2.
    let bottom_circle =
        Circle::with_x_axis(pt(0.0, 0.0, 0.0), z, x, major + minor).expect("circle");
    let bottom = arc_edge(&mut topology, bottom_circle, p00, p10);
    // u = pi/2: tube section, v from 0 to pi/2.
    let right_circle = Circle::with_x_axis(pt(0.0, major, 0.0), x, y, minor).expect("circle");
    let right = arc_edge(&mut topology, right_circle, p10, p11);
    // v = pi/2: top circle, u from 0 to pi/2.
    let top_circle = Circle::with_x_axis(pt(0.0, 0.0, minor), z, x, major).expect("circle");
    let top = arc_edge(&mut topology, top_circle, p01, p11);
    // u = 0: tube section, v from 0 to pi/2.
    let left_circle = Circle::with_x_axis(
        pt(major, 0.0, 0.0),
        dir(0.0, -1.0, 0.0),
        x,
        minor,
    )
    .expect("circle");
    let left = arc_edge(&mut topology, left_circle, p00, p01);
    let wire = topology
        .add_wire(&[bottom, right, top.reversed(), left.reversed()])
        .expect("patch wire");
    let torus = Torus::with_x_axis(pt(0.0, 0.0, 0.0), z, x, major, minor).expect("torus");
    let face = topology
        .add_face(Some(surface_handle(SurfaceGeom::Torus(torus))), wire, &[])
        .expect("patch face");

    let exact_area = minor * (major * FRAC_PI_2 * FRAC_PI_2 + minor * FRAC_PI_2 * 1.0);
    let distance = |p: Point3| {
        let rho = p.x.hypot(p.y);
        (rho - major).hypot(p.z) - minor
    };
    for linear in [0.1, 0.02, 0.005] {
        let deflection = Deflection::new(linear, ANGULAR);
        let tm = mesh_topology(&topology, face, deflection).expect("mesh");
        let check = tm.mesh.watertight_check();
        let boundary_segments: usize = tm
            .mesh
            .edge_polylines
            .values()
            .map(|polyline| polyline.len() - 1)
            .sum();
        assert_eq!(check.boundary_edges, boundary_segments, "only the patch rim is open");
        assert_eq!(check.non_manifold_edges, 0);
        assert_eq!(check.inconsistent_edges, 0);
        let worst = max_chordal(&tm, 0, &distance);
        assert!(
            worst <= linear * (1.0 + 1.0e-6) + 1.0e-9,
            "chordal error {worst} > {linear}"
        );
        let mesh_area = area(&tm.mesh);
        // A torus has saddle (negative Gaussian curvature) regions, where an
        // inscribed triangle mesh can exceed the surface area, so bound the
        // error from both sides instead of requiring mesh ≤ exact.
        assert!(
            mesh_area <= exact_area * 1.02,
            "area {mesh_area} more than 2% above {exact_area}"
        );
        assert!(mesh_area >= exact_area * 0.9, "area {mesh_area} too small");
        // Triangles face away from the tube axis.
        for t in 0..tm.mesh.triangles.len() {
            let triangle = tm.mesh.triangles[t];
            let a = tm.mesh.vertices[triangle[0] as usize];
            let rho = a.x.hypot(a.y);
            let tube_center = Point3::new(a.x * major / rho, a.y * major / rho, 0.0);
            let outward = a - tube_center;
            let normal = tm.mesh.triangle_normal(t).expect("normal");
            assert!(normal.dot(outward) > 0.0, "triangle {t} faces inward");
        }
        let moved = mesh_topology(&topology, face.transformed(motion()), deflection).expect("moved");
        assert_eq!(moved.mesh.triangles.len(), tm.mesh.triangles.len());
        let again = mesh_topology(&topology, face, deflection).expect("again");
        assert_eq!(again, tm);
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[test]
fn bad_input_reports_errors() {
    let mut topology = Topology::new();
    let a = topology.add_vertex(pt(0.0, 0.0, 0.0));
    let b = topology.add_vertex(pt(1.0, 0.0, 0.0));
    let c = topology.add_vertex(pt(0.0, 1.0, 0.0));
    let ab = topology.add_line_edge(a, b).expect("edge");
    let bc = topology.add_line_edge(b, c).expect("edge");
    let ca = topology.add_line_edge(c, a).expect("edge");
    let wire = topology.add_wire(&[ab, bc, ca]).expect("wire");
    let no_surface = topology.add_face(None, wire, &[]).expect("face");
    let result = mesh_topology(&topology, no_surface, Deflection::new(0.1, ANGULAR));
    assert!(matches!(result, Err(BrepMeshError::MissingSurface(_))));

    let result = mesh_topology(&topology, a, Deflection::new(0.1, ANGULAR));
    assert!(matches!(result, Err(BrepMeshError::Empty)));
    let result = mesh_topology(&topology, wire, Deflection::new(0.1, ANGULAR));
    assert!(matches!(result, Err(BrepMeshError::Empty)));
}
