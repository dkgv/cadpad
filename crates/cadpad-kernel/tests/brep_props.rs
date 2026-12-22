use std::f64::consts::{FRAC_PI_2, PI, TAU};

use cadpad_kernel::analysis::MassProperties;
use cadpad_kernel::brep_props::{
    BrepPropsError, edge_length, face_properties, topology_mass_properties,
};
use cadpad_kernel::curves::Circle;
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, curve_handle, surface_handle};
use cadpad_kernel::math::{Direction3, Point2, Point3, Transform3, Vector3};
use cadpad_kernel::surfaces::{Cone, Cylinder, ParameterCurve, Plane, Sphere, Torus};
use cadpad_kernel::topology::{Orientation, Shape, Topology};

const TOL: f64 = 1e-9;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dir(x: f64, y: f64, z: f64) -> Direction3 {
    Vector3::new(x, y, z).normalize().unwrap()
}

fn pt(x: f64, y: f64, z: f64) -> Point3 {
    Point3::new(x, y, z)
}

fn line_pc(a: (f64, f64), b: (f64, f64)) -> ParameterCurve {
    ParameterCurve::line(Point2::new(a.0, a.1), Point2::new(b.0, b.1))
}

fn close(actual: f64, expected: f64, label: &str) {
    let allowed = TOL * expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= allowed,
        "{label}: got {actual:.15e}, expected {expected:.15e}, diff {:.3e}",
        (actual - expected).abs()
    );
}

struct Expect {
    volume: f64,
    area: f64,
    centroid: Point3,
    inertia: [[f64; 3]; 3],
}

fn diag(ixx: f64, iyy: f64, izz: f64) -> [[f64; 3]; 3] {
    [[ixx, 0.0, 0.0], [0.0, iyy, 0.0], [0.0, 0.0, izz]]
}

fn check_mass(m: &MassProperties, e: &Expect, label: &str) {
    close(m.volume, e.volume, &format!("{label} volume"));
    close(m.area, e.area, &format!("{label} area"));
    close(m.centroid.x, e.centroid.x, &format!("{label} centroid x"));
    close(m.centroid.y, e.centroid.y, &format!("{label} centroid y"));
    close(m.centroid.z, e.centroid.z, &format!("{label} centroid z"));
    let scale = e.inertia[0][0].abs().max(e.inertia[1][1].abs()).max(e.inertia[2][2].abs());
    for i in 0..3 {
        for j in 0..3 {
            let allowed = TOL * scale;
            assert!(
                (m.inertia[i][j] - e.inertia[i][j]).abs() <= allowed,
                "{label} inertia[{i}][{j}]: got {:.15e}, expected {:.15e}",
                m.inertia[i][j],
                e.inertia[i][j]
            );
        }
    }
}

fn motion() -> Transform3 {
    let rotation = Transform3::from_axis_angle(dir(1.0, 2.0, 3.0), 37.0_f64.to_radians());
    Transform3::from_translation(Vector3::new(1e4, -1e4, 1e4)).compose(rotation)
}

/// Check the solid as built and after a rigid motion applied as a placement.
fn check_solid(topo: &Topology, solid: Shape, e: &Expect, label: &str) {
    let m = topology_mass_properties(topo, solid).expect("mass properties");
    check_mass(&m, e, label);

    let t = motion();
    let moved = topology_mass_properties(topo, solid.transformed(t)).expect("moved mass");
    let r = t.rotation().to_rotation_matrix();
    let mut rotated = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            for a in 0..3 {
                for b in 0..3 {
                    rotated[i][j] += r[i][a] * e.inertia[a][b] * r[j][b];
                }
            }
        }
    }
    let expected = Expect {
        volume: e.volume,
        area: e.area,
        centroid: t.transform_point(e.centroid),
        inertia: rotated,
    };
    check_mass(&moved, &expected, &format!("{label} (rigid motion)"));
}

fn plane(origin: Point3, normal: Direction3, x_axis: Direction3) -> SurfaceGeom {
    SurfaceGeom::Plane(Plane {
        origin,
        normal,
        x_axis,
    })
}

/// Planar face from a polygon with optional hole edge loops.
fn plane_face(topo: &mut Topology, pts: &[Point3], normal: Vector3, holes: &[Vec<Shape>]) -> Shape {
    let vertices: Vec<Shape> = pts.iter().map(|p| topo.add_vertex(*p)).collect();
    let n = pts.len();
    let edges: Vec<Shape> = (0..n)
        .map(|i| topo.add_line_edge(vertices[i], vertices[(i + 1) % n]).unwrap())
        .collect();
    let surface = plane(
        pts[0],
        normal.normalize().unwrap(),
        (pts[1] - pts[0]).normalize().unwrap(),
    );
    let hole_refs: Vec<&[Shape]> = holes.iter().map(|h| h.as_slice()).collect();
    topo.add_face_from_edges(Some(surface_handle(surface)), &edges, &hole_refs)
        .unwrap()
}

fn circle_edge(topo: &mut Topology, center: Point3, radius: f64) -> Shape {
    let circle = Circle::with_x_axis(center, dir(0.0, 0.0, 1.0), dir(1.0, 0.0, 0.0), radius)
        .unwrap();
    let vertex = topo.add_vertex(pt(center.x + radius, center.y, center.z));
    topo.add_edge(
        curve_handle(CurveGeom::Circle(circle)),
        (0.0, TAU),
        vertex,
        vertex,
    )
    .unwrap()
}

fn disc_face(topo: &mut Topology, origin: Point3, normal_z: f64, rim: Shape) -> Shape {
    let surface = plane(origin, dir(0.0, 0.0, normal_z), dir(1.0, 0.0, 0.0));
    let wire = topo.add_wire(&[rim]).unwrap();
    topo.add_face(Some(surface_handle(surface)), wire, &[]).unwrap()
}

/// The six outward polygon loops of an axis-aligned box.
fn box_polygons(lo: Point3, hi: Point3) -> Vec<(Vec<Point3>, Vector3)> {
    let (x0, y0, z0) = (lo.x, lo.y, lo.z);
    let (x1, y1, z1) = (hi.x, hi.y, hi.z);
    vec![
        (
            vec![pt(x0, y0, z0), pt(x0, y1, z0), pt(x1, y1, z0), pt(x1, y0, z0)],
            Vector3::new(0.0, 0.0, -1.0),
        ),
        (
            vec![pt(x0, y0, z1), pt(x1, y0, z1), pt(x1, y1, z1), pt(x0, y1, z1)],
            Vector3::new(0.0, 0.0, 1.0),
        ),
        (
            vec![pt(x0, y0, z0), pt(x1, y0, z0), pt(x1, y0, z1), pt(x0, y0, z1)],
            Vector3::new(0.0, -1.0, 0.0),
        ),
        (
            vec![pt(x0, y1, z0), pt(x0, y1, z1), pt(x1, y1, z1), pt(x1, y1, z0)],
            Vector3::new(0.0, 1.0, 0.0),
        ),
        (
            vec![pt(x0, y0, z0), pt(x0, y0, z1), pt(x0, y1, z1), pt(x0, y1, z0)],
            Vector3::new(-1.0, 0.0, 0.0),
        ),
        (
            vec![pt(x1, y0, z0), pt(x1, y1, z0), pt(x1, y1, z1), pt(x1, y0, z1)],
            Vector3::new(1.0, 0.0, 0.0),
        ),
    ]
}

fn box_shell(topo: &mut Topology, lo: Point3, hi: Point3, reversed: bool) -> Shape {
    let faces: Vec<Shape> = box_polygons(lo, hi)
        .iter()
        .map(|(pts, normal)| {
            let face = plane_face(topo, pts, *normal, &[]);
            if reversed { face.reversed() } else { face }
        })
        .collect();
    topo.add_shell(&faces).unwrap()
}

fn box_inertia(volume: f64, a: f64, b: f64, c: f64) -> [[f64; 3]; 3] {
    diag(
        volume * (b * b + c * c) / 12.0,
        volume * (a * a + c * c) / 12.0,
        volume * (a * a + b * b) / 12.0,
    )
}

/// Cylinder wall (axis +Z) with a seam edge; returns `(wall, bottom rim, top rim)`.
fn cylinder_wall(
    topo: &mut Topology,
    base: Point3,
    radius: f64,
    height: f64,
    pcurves: bool,
) -> (Shape, Shape, Shape) {
    let bottom = circle_edge(topo, base, radius);
    let top = circle_edge(topo, pt(base.x, base.y, base.z + height), radius);
    let (vb, _) = topo.edge_vertices(bottom).unwrap();
    let (vt, _) = topo.edge_vertices(top).unwrap();
    let seam_curve = CurveGeom::Segment {
        start: pt(base.x + radius, base.y, base.z),
        end: pt(base.x + radius, base.y, base.z + height),
    };
    let seam = topo
        .add_edge(curve_handle(seam_curve), (0.0, 1.0), vb, vt)
        .unwrap();
    let wire = topo
        .add_wire(&[bottom, seam, top.reversed(), seam.reversed()])
        .unwrap();
    let surface = SurfaceGeom::Cylinder(Cylinder {
        origin: base,
        axis: dir(0.0, 0.0, 1.0),
        x_axis: dir(1.0, 0.0, 0.0),
        radius,
    });
    let wall = topo.add_face(Some(surface_handle(surface)), wire, &[]).unwrap();
    if pcurves {
        let id = wall.id();
        topo.attach_pcurve(id, bottom.id(), line_pc((0.0, 0.0), (TAU, 0.0))).unwrap();
        topo.attach_oriented_pcurve(
            id,
            seam.id(),
            Orientation::Forward,
            line_pc((TAU, 0.0), (TAU, height)),
        )
        .unwrap();
        topo.attach_oriented_pcurve(
            id,
            seam.id(),
            Orientation::Reversed,
            line_pc((0.0, 0.0), (0.0, height)),
        )
        .unwrap();
        topo.attach_pcurve(id, top.id(), line_pc((0.0, height), (TAU, height))).unwrap();
    }
    (wall, bottom, top)
}

// ---------------------------------------------------------------------------
// Box
// ---------------------------------------------------------------------------

fn box_expectation() -> Expect {
    Expect {
        volume: 6000.0,
        area: 2200.0,
        centroid: pt(5.0, 10.0, 15.0),
        inertia: box_inertia(6000.0, 10.0, 20.0, 30.0),
    }
}

#[test]
fn box_10_20_30_exact() {
    let mut topo = Topology::new();
    let shell = box_shell(&mut topo, pt(0.0, 0.0, 0.0), pt(10.0, 20.0, 30.0), false);
    let solid = topo.add_solid(&[shell]).unwrap();
    check_solid(&topo, solid, &box_expectation(), "box");
}

#[test]
fn box_from_topology_polygon_faces_uses_planar_surfaces() {
    let mut topo = Topology::new();
    let faces: Vec<Shape> = box_polygons(pt(0.0, 0.0, 0.0), pt(10.0, 20.0, 30.0))
        .iter()
        .map(|(pts, _)| topo.add_polygon_face(pts).unwrap())
        .collect();
    let shell = topo.add_shell(&faces).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();
    check_solid(&topo, solid, &box_expectation(), "polygon box");
}

#[test]
fn box_face_properties() {
    let mut topo = Topology::new();
    let top = plane_face(
        &mut topo,
        &[pt(0.0, 0.0, 30.0), pt(10.0, 0.0, 30.0), pt(10.0, 20.0, 30.0), pt(0.0, 20.0, 30.0)],
        Vector3::new(0.0, 0.0, 1.0),
        &[],
    );
    let props = face_properties(&topo, top).unwrap();
    close(props.area, 200.0, "area");
    close(props.perimeter, 60.0, "perimeter");
    close(props.centroid.x, 5.0, "cx");
    close(props.centroid.y, 10.0, "cy");
    close(props.centroid.z, 30.0, "cz");
    let n = props.plane_normal.unwrap();
    close(n.z, 1.0, "normal z");

    let flipped = face_properties(&topo, top.reversed()).unwrap();
    close(flipped.area, 200.0, "reversed area");
    close(flipped.plane_normal.unwrap().z, -1.0, "reversed normal z");

    let moved = face_properties(&topo, top.transformed(motion())).unwrap();
    close(moved.area, 200.0, "moved area");
    close(moved.perimeter, 60.0, "moved perimeter");
    let c = motion().transform_point(pt(5.0, 10.0, 30.0));
    close(moved.centroid.x, c.x, "moved cx");
    close(moved.centroid.y, c.y, "moved cy");
    close(moved.centroid.z, c.z, "moved cz");
}

// ---------------------------------------------------------------------------
// Cylinder
// ---------------------------------------------------------------------------

fn cylinder_expectation(radius: f64, height: f64) -> Expect {
    let volume = PI * radius * radius * height;
    Expect {
        volume,
        area: 2.0 * PI * radius * radius + 2.0 * PI * radius * height,
        centroid: pt(0.0, 0.0, height / 2.0),
        inertia: diag(
            volume * (3.0 * radius * radius + height * height) / 12.0,
            volume * (3.0 * radius * radius + height * height) / 12.0,
            0.5 * volume * radius * radius,
        ),
    }
}

fn build_cylinder(pcurves: bool) -> (Topology, Shape) {
    let (radius, height) = (5.0, 20.0);
    let mut topo = Topology::new();
    let base = pt(0.0, 0.0, 0.0);
    let (wall, bottom, top) = cylinder_wall(&mut topo, base, radius, height, pcurves);
    let bottom_disc = disc_face(&mut topo, base, -1.0, bottom.reversed());
    let top_disc = disc_face(&mut topo, pt(0.0, 0.0, height), 1.0, top);
    let shell = topo.add_shell(&[wall, bottom_disc, top_disc]).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();
    (topo, solid)
}

#[test]
fn cylinder_r5_h20_with_pcurves() {
    let (topo, solid) = build_cylinder(true);
    check_solid(&topo, solid, &cylinder_expectation(5.0, 20.0), "cylinder pcurves");
}

#[test]
fn cylinder_r5_h20_by_inversion() {
    let (topo, solid) = build_cylinder(false);
    check_solid(&topo, solid, &cylinder_expectation(5.0, 20.0), "cylinder inverted");
}

#[test]
fn cylinder_wall_face_properties() {
    let mut topo = Topology::new();
    let (wall, _, _) = cylinder_wall(&mut topo, pt(0.0, 0.0, 0.0), 5.0, 20.0, true);
    let props = face_properties(&topo, wall).unwrap();
    close(props.area, 2.0 * PI * 5.0 * 20.0, "wall area");
    // Two circles plus the seam used twice.
    close(props.perimeter, 4.0 * PI * 5.0 + 40.0, "wall perimeter");
    assert!(props.plane_normal.is_none());
    close(props.centroid.z, 10.0, "wall centroid z");
    close(props.centroid.x, 0.0, "wall centroid x");
}

// ---------------------------------------------------------------------------
// Sphere
// ---------------------------------------------------------------------------

#[test]
fn sphere_r7_single_face_with_seam_and_poles() {
    let radius = 7.0;
    let center = pt(3.0, -2.0, 5.0);
    let mut topo = Topology::new();
    let south = topo.add_vertex(pt(center.x, center.y, center.z - radius));
    let north = topo.add_vertex(pt(center.x, center.y, center.z + radius));
    let meridian = Circle::with_x_axis(center, dir(0.0, -1.0, 0.0), dir(1.0, 0.0, 0.0), radius)
        .unwrap();
    let seam = topo
        .add_edge(
            curve_handle(CurveGeom::Circle(meridian)),
            (-FRAC_PI_2, FRAC_PI_2),
            south,
            north,
        )
        .unwrap();
    let south_pole = topo
        .add_edge(
            curve_handle(CurveGeom::Segment {
                start: pt(center.x, center.y, center.z - radius),
                end: pt(center.x, center.y, center.z - radius),
            }),
            (0.0, 1.0),
            south,
            south,
        )
        .unwrap();
    let north_pole = topo
        .add_edge(
            curve_handle(CurveGeom::Segment {
                start: pt(center.x, center.y, center.z + radius),
                end: pt(center.x, center.y, center.z + radius),
            }),
            (0.0, 1.0),
            north,
            north,
        )
        .unwrap();
    let wire = topo
        .add_wire(&[south_pole, seam, north_pole.reversed(), seam.reversed()])
        .unwrap();
    let surface = SurfaceGeom::Sphere(Sphere {
        center,
        axis: dir(0.0, 0.0, 1.0),
        x_axis: dir(1.0, 0.0, 0.0),
        radius,
    });
    let face = topo.add_face(Some(surface_handle(surface)), wire, &[]).unwrap();
    let id = face.id();
    topo.attach_pcurve(id, south_pole.id(), line_pc((0.0, -FRAC_PI_2), (TAU, -FRAC_PI_2)))
        .unwrap();
    topo.attach_oriented_pcurve(
        id,
        seam.id(),
        Orientation::Forward,
        line_pc((TAU, -FRAC_PI_2), (TAU, FRAC_PI_2)),
    )
    .unwrap();
    topo.attach_oriented_pcurve(
        id,
        seam.id(),
        Orientation::Reversed,
        line_pc((0.0, -FRAC_PI_2), (0.0, FRAC_PI_2)),
    )
    .unwrap();
    topo.attach_pcurve(id, north_pole.id(), line_pc((0.0, FRAC_PI_2), (TAU, FRAC_PI_2)))
        .unwrap();
    let shell = topo.add_shell(&[face]).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();

    let volume = 4.0 / 3.0 * PI * radius.powi(3);
    let moment = 0.4 * volume * radius * radius;
    let expected = Expect {
        volume,
        area: 4.0 * PI * radius * radius,
        centroid: center,
        inertia: diag(moment, moment, moment),
    };
    check_solid(&topo, solid, &expected, "sphere");
}

#[test]
fn hemisphere_cap_with_single_winding_loop() {
    let radius = 7.0;
    let center = pt(1.0, 2.0, 3.0);
    let mut topo = Topology::new();
    let equator = circle_edge(&mut topo, center, radius);
    let surface = SurfaceGeom::Sphere(Sphere {
        center,
        axis: dir(0.0, 0.0, 1.0),
        x_axis: dir(1.0, 0.0, 0.0),
        radius,
    });
    let wire = topo.add_wire(&[equator]).unwrap();
    let cap = topo.add_face(Some(surface_handle(surface)), wire, &[]).unwrap();
    let disc = disc_face(&mut topo, center, -1.0, equator.reversed());
    let shell = topo.add_shell(&[cap, disc]).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();

    let volume = 2.0 / 3.0 * PI * radius.powi(3);
    let i_axis = 0.4 * volume * radius * radius;
    let expected = Expect {
        volume,
        area: 3.0 * PI * radius * radius,
        centroid: pt(center.x, center.y, center.z + 3.0 * radius / 8.0),
        // Inertia of a solid hemisphere about its own centroid.
        inertia: diag(
            i_axis - volume * (3.0 * radius / 8.0).powi(2),
            i_axis - volume * (3.0 * radius / 8.0).powi(2),
            i_axis,
        ),
    };
    check_solid(&topo, solid, &expected, "hemisphere");
}

// ---------------------------------------------------------------------------
// Plate with a through-hole
// ---------------------------------------------------------------------------

fn build_plate(pcurves: bool) -> (Topology, Shape, Shape) {
    let (w, d, t) = (100.0, 60.0, 5.0);
    let (hole_r, cx, cy) = (5.0, 50.0, 30.0);
    let mut topo = Topology::new();
    let (hole_wall, hole_bottom, hole_top) =
        cylinder_wall(&mut topo, pt(cx, cy, 0.0), hole_r, t, pcurves);

    let top = plane_face(
        &mut topo,
        &[pt(0.0, 0.0, t), pt(w, 0.0, t), pt(w, d, t), pt(0.0, d, t)],
        Vector3::new(0.0, 0.0, 1.0),
        &[vec![hole_top.reversed()]],
    );
    let bottom = plane_face(
        &mut topo,
        &[pt(0.0, 0.0, 0.0), pt(0.0, d, 0.0), pt(w, d, 0.0), pt(w, 0.0, 0.0)],
        Vector3::new(0.0, 0.0, -1.0),
        &[vec![hole_bottom]],
    );
    let mut faces = vec![top, bottom, hole_wall.reversed()];
    for (pts, normal) in box_polygons(pt(0.0, 0.0, 0.0), pt(w, d, t)).into_iter().skip(2) {
        faces.push(plane_face(&mut topo, &pts, normal, &[]));
    }
    assert_eq!(faces.len(), 7);
    let shell = topo.add_shell(&faces).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();
    (topo, solid, hole_wall.reversed())
}

fn plate_expectation() -> Expect {
    let box_volume = 100.0 * 60.0 * 5.0;
    let hole_volume = PI * 25.0 * 5.0;
    let box_i = box_inertia(box_volume, 100.0, 60.0, 5.0);
    let hole_axial = 0.5 * hole_volume * 25.0;
    let hole_transverse = hole_volume * (3.0 * 25.0 + 25.0) / 12.0;
    Expect {
        volume: box_volume - hole_volume,
        area: 2.0 * 6000.0 + 2.0 * 500.0 + 2.0 * 300.0,
        centroid: pt(50.0, 30.0, 2.5),
        inertia: diag(
            box_i[0][0] - hole_transverse,
            box_i[1][1] - hole_transverse,
            box_i[2][2] - hole_axial,
        ),
    }
}

#[test]
fn plate_with_through_hole_with_pcurves() {
    let (topo, solid, _) = build_plate(true);
    let expected = plate_expectation();
    close(expected.volume, 30000.0 - 125.0 * PI, "closed form sanity");
    check_solid(&topo, solid, &expected, "plate pcurves");
}

#[test]
fn plate_with_through_hole_by_inversion() {
    let (topo, solid, _) = build_plate(false);
    check_solid(&topo, solid, &plate_expectation(), "plate inverted");
}

#[test]
fn plate_hole_wall_and_top_face_properties() {
    let (topo, _, hole_wall) = build_plate(true);
    let props = face_properties(&topo, hole_wall).unwrap();
    close(props.area, 2.0 * PI * 5.0 * 5.0, "hole wall area");
    assert!(props.plane_normal.is_none());

    let (topo, _, _) = build_plate(false);
    let top = topo
        .ids_with_kind(cadpad_kernel::topology::ShapeKind::Face)
        .into_iter()
        .map(|id| Shape::new(id, Orientation::Forward, Transform3::IDENTITY))
        .find(|face| {
            face_properties(&topo, *face)
                .ok()
                .and_then(|p| p.plane_normal)
                .is_some_and(|n| n.z > 0.5)
        })
        .expect("top face");
    let props = face_properties(&topo, top).unwrap();
    close(props.area, 6000.0 - 25.0 * PI, "top area");
    close(props.perimeter, 320.0 + 10.0 * PI, "top perimeter");
    close(props.centroid.x, 50.0, "top cx");
    close(props.centroid.y, 30.0, "top cy");
    close(props.centroid.z, 5.0, "top cz");
}

// ---------------------------------------------------------------------------
// Torus
// ---------------------------------------------------------------------------

fn build_torus(pcurves: bool) -> (Topology, Shape) {
    let (major, minor) = (30.0, 8.0);
    let center = pt(1.0, -2.0, 3.0);
    let mut topo = Topology::new();
    let outer = circle_edge(&mut topo, center, major + minor);
    let (vertex, _) = topo.edge_vertices(outer).unwrap();
    let tube = Circle::with_x_axis(
        pt(center.x + major, center.y, center.z),
        dir(0.0, -1.0, 0.0),
        dir(1.0, 0.0, 0.0),
        minor,
    )
    .unwrap();
    let meridian = topo
        .add_edge(curve_handle(CurveGeom::Circle(tube)), (0.0, TAU), vertex, vertex)
        .unwrap();
    let wire = topo
        .add_wire(&[outer, meridian, outer.reversed(), meridian.reversed()])
        .unwrap();
    let surface = SurfaceGeom::Torus(Torus {
        center,
        axis: dir(0.0, 0.0, 1.0),
        x_axis: dir(1.0, 0.0, 0.0),
        major_radius: major,
        minor_radius: minor,
    });
    let face = topo.add_face(Some(surface_handle(surface)), wire, &[]).unwrap();
    if pcurves {
        let id = face.id();
        topo.attach_oriented_pcurve(
            id,
            outer.id(),
            Orientation::Forward,
            line_pc((0.0, 0.0), (TAU, 0.0)),
        )
        .unwrap();
        topo.attach_oriented_pcurve(
            id,
            outer.id(),
            Orientation::Reversed,
            line_pc((0.0, TAU), (TAU, TAU)),
        )
        .unwrap();
        topo.attach_oriented_pcurve(
            id,
            meridian.id(),
            Orientation::Forward,
            line_pc((TAU, 0.0), (TAU, TAU)),
        )
        .unwrap();
        topo.attach_oriented_pcurve(
            id,
            meridian.id(),
            Orientation::Reversed,
            line_pc((0.0, 0.0), (0.0, TAU)),
        )
        .unwrap();
    }
    let shell = topo.add_shell(&[face]).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();
    (topo, solid)
}

fn torus_expectation() -> Expect {
    let (major, minor) = (30.0_f64, 8.0_f64);
    let volume = 2.0 * PI * PI * major * minor * minor;
    Expect {
        volume,
        area: 4.0 * PI * PI * major * minor,
        centroid: pt(1.0, -2.0, 3.0),
        inertia: diag(
            volume * (4.0 * major * major + 5.0 * minor * minor) / 8.0,
            volume * (4.0 * major * major + 5.0 * minor * minor) / 8.0,
            volume * (4.0 * major * major + 3.0 * minor * minor) / 4.0,
        ),
    }
}

#[test]
fn torus_with_pcurves() {
    let (topo, solid) = build_torus(true);
    check_solid(&topo, solid, &torus_expectation(), "torus pcurves");
}

#[test]
fn torus_by_inversion() {
    let (topo, solid) = build_torus(false);
    check_solid(&topo, solid, &torus_expectation(), "torus inverted");
}

// ---------------------------------------------------------------------------
// Voids
// ---------------------------------------------------------------------------

#[test]
fn solid_with_void_subtracts() {
    let mut topo = Topology::new();
    let outer = box_shell(&mut topo, pt(0.0, 0.0, 0.0), pt(10.0, 10.0, 10.0), false);
    let inner = box_shell(&mut topo, pt(3.0, 3.0, 3.0), pt(7.0, 7.0, 7.0), true);
    let solid = topo.add_solid(&[outer, inner]).unwrap();
    let outer_i = box_inertia(1000.0, 10.0, 10.0, 10.0);
    let inner_i = box_inertia(64.0, 4.0, 4.0, 4.0);
    let expected = Expect {
        volume: 936.0,
        area: 600.0 + 96.0,
        centroid: pt(5.0, 5.0, 5.0),
        inertia: diag(
            outer_i[0][0] - inner_i[0][0],
            outer_i[1][1] - inner_i[1][1],
            outer_i[2][2] - inner_i[2][2],
        ),
    };
    check_solid(&topo, solid, &expected, "void solid");
}

// ---------------------------------------------------------------------------
// Edges and errors
// ---------------------------------------------------------------------------

#[test]
fn edge_lengths_closed_form_and_numeric() {
    let mut topo = Topology::new();
    let circle = circle_edge(&mut topo, pt(0.0, 0.0, 0.0), 5.0);
    close(edge_length(&topo, circle), 10.0 * PI, "circle");
    close(edge_length(&topo, circle.reversed()), 10.0 * PI, "reversed circle");

    let a = topo.add_vertex(pt(0.0, 0.0, 0.0));
    let b = topo.add_vertex(pt(3.0, 4.0, 12.0));
    let segment = topo.add_line_edge(a, b).unwrap();
    close(edge_length(&topo, segment), 13.0, "segment");

    let arc_circle = Circle::with_x_axis(pt(0.0, 0.0, 0.0), dir(0.0, 0.0, 1.0), dir(1.0, 0.0, 0.0), 4.0)
        .unwrap();
    let p0 = topo.add_vertex(pt(4.0, 0.0, 0.0));
    let p1 = topo.add_vertex(pt(0.0, 4.0, 0.0));
    let arc = topo
        .add_edge(curve_handle(CurveGeom::Circle(arc_circle)), (0.0, FRAC_PI_2), p0, p1)
        .unwrap();
    close(edge_length(&topo, arc), 2.0 * PI, "quarter circle");

    // A curve known only through a callable exercises the numeric path.
    let quarter = topo
        .add_edge_from_fn(
            |t| pt(4.0 * t.cos(), 4.0 * t.sin(), 0.0),
            (0.0, FRAC_PI_2),
        )
        .unwrap();
    let numeric = edge_length(&topo, quarter);
    assert!((numeric - 2.0 * PI).abs() <= 1e-6 * 2.0 * PI, "callable quarter: {numeric}");
}

#[test]
fn errors_instead_of_panics() {
    let mut topo = Topology::new();
    let vertex = topo.add_vertex(pt(0.0, 0.0, 0.0));
    assert_eq!(
        topology_mass_properties(&topo, vertex),
        Err(BrepPropsError::Empty)
    );

    // A face without any surface reports MissingSurface.
    let pts = [pt(0.0, 0.0, 0.0), pt(1.0, 0.0, 0.0), pt(1.0, 1.0, 0.0), pt(0.0, 1.0, 0.0)];
    let vertices: Vec<Shape> = pts.iter().map(|p| topo.add_vertex(*p)).collect();
    let edges: Vec<Shape> = (0..4)
        .map(|i| topo.add_line_edge(vertices[i], vertices[(i + 1) % 4]).unwrap())
        .collect();
    let face = topo.add_face_from_edges(None, &edges, &[]).unwrap();
    assert_eq!(
        face_properties(&topo, face),
        Err(BrepPropsError::MissingSurface(face.id()))
    );
    assert!(matches!(
        face_properties(&topo, vertex),
        Err(BrepPropsError::BadTrim { .. })
    ));
}

// ---------------------------------------------------------------------------
// Exact low-order integration paths (plane, cylinder and cone rulings)
// ---------------------------------------------------------------------------

fn tight(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= 1e-12 * expected.abs().max(1.0),
        "{label}: got {actual:.15e}, expected {expected:.15e}"
    );
}

#[test]
fn moved_reversed_plane_face_with_hole_matches_closed_form() {
    let mut topo = Topology::new();
    let corners = [pt(2.0, 2.0, 30.0), pt(2.0, 4.0, 30.0), pt(4.0, 4.0, 30.0), pt(4.0, 2.0, 30.0)];
    let vertices: Vec<Shape> = corners.iter().map(|p| topo.add_vertex(*p)).collect();
    let hole: Vec<Shape> = (0..4)
        .map(|i| topo.add_line_edge(vertices[i], vertices[(i + 1) % 4]).unwrap())
        .collect();
    let face = plane_face(
        &mut topo,
        &[pt(0.0, 0.0, 30.0), pt(10.0, 0.0, 30.0), pt(10.0, 20.0, 30.0), pt(0.0, 20.0, 30.0)],
        Vector3::new(0.0, 0.0, 1.0),
        &[hole],
    );
    let props = face_properties(&topo, face.reversed().transformed(motion())).unwrap();
    tight(props.area, 196.0, "area");
    let local = pt((200.0 * 5.0 - 4.0 * 3.0) / 196.0, (200.0 * 10.0 - 4.0 * 3.0) / 196.0, 30.0);
    let centroid = motion().transform_point(local);
    tight(props.centroid.x, centroid.x, "cx");
    tight(props.centroid.y, centroid.y, "cy");
    tight(props.centroid.z, centroid.z, "cz");
    let expected = -motion().transform_vector(Vector3::new(0.0, 0.0, 1.0));
    let normal = props.plane_normal.unwrap();
    assert!((normal - expected).length() <= 1e-12);
}

/// Capped wall between heights `h1` and `h2` of a surface whose `v` is the
/// height. A seamed wall integrates along `u`; a `banded` one has two winding
/// loops and integrates along the ruling.
fn capped_wall(
    surface: SurfaceGeom,
    (h1, r1): (f64, f64),
    (h2, r2): (f64, f64),
    banded: bool,
) -> (Topology, Shape) {
    let mut topo = Topology::new();
    let bottom = circle_edge(&mut topo, pt(0.0, 0.0, h1), r1);
    let top = circle_edge(&mut topo, pt(0.0, 0.0, h2), r2);
    let surface = surface_handle(surface);
    let wall = if banded {
        let outer = topo.add_wire(&[bottom]).unwrap();
        let inner = topo.add_wire(&[top.reversed()]).unwrap();
        topo.add_face(Some(surface), outer, &[inner]).unwrap()
    } else {
        let (vb, _) = topo.edge_vertices(bottom).unwrap();
        let (vt, _) = topo.edge_vertices(top).unwrap();
        let seam_curve = CurveGeom::Segment {
            start: pt(r1, 0.0, h1),
            end: pt(r2, 0.0, h2),
        };
        let seam = topo
            .add_edge(curve_handle(seam_curve), (0.0, 1.0), vb, vt)
            .unwrap();
        let wire = topo
            .add_wire(&[bottom, seam, top.reversed(), seam.reversed()])
            .unwrap();
        let wall = topo.add_face(Some(surface), wire, &[]).unwrap();
        for (orientation, u) in [(Orientation::Forward, TAU), (Orientation::Reversed, 0.0)] {
            topo.attach_oriented_pcurve(wall.id(), seam.id(), orientation, line_pc((u, h1), (u, h2)))
                .unwrap();
        }
        wall
    };
    topo.attach_pcurve(wall.id(), bottom.id(), line_pc((0.0, h1), (TAU, h1))).unwrap();
    topo.attach_pcurve(wall.id(), top.id(), line_pc((0.0, h2), (TAU, h2))).unwrap();
    let bottom_disc = disc_face(&mut topo, pt(0.0, 0.0, h1), -1.0, bottom.reversed());
    let top_disc = disc_face(&mut topo, pt(0.0, 0.0, h2), 1.0, top);
    let shell = topo.add_shell(&[wall, bottom_disc, top_disc]).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();
    (topo, solid)
}

#[test]
fn cylinder_mass_properties_are_exact_to_rounding() {
    let surface = SurfaceGeom::Cylinder(
        Cylinder::with_x_axis(pt(0.0, 0.0, 0.0), dir(0.0, 0.0, 1.0), dir(1.0, 0.0, 0.0), 5.0)
            .unwrap(),
    );
    let e = cylinder_expectation(5.0, 20.0);
    for banded in [false, true] {
        let (topo, solid) = capped_wall(surface.clone(), (0.0, 5.0), (20.0, 5.0), banded);
        let m = topology_mass_properties(&topo, solid).unwrap();
        tight(m.volume, e.volume, "volume");
        tight(m.area, e.area, "area");
        tight(m.centroid.z, e.centroid.z, "cz");
        for i in 0..3 {
            tight(m.inertia[i][i], e.inertia[i][i], "inertia");
        }
    }
}

#[test]
fn cone_frustum_mass_properties_are_exact_to_rounding() {
    let tan = 0.5_f64;
    let (h1, h2) = (4.0_f64, 10.0_f64);
    let (r1, r2) = (h1 * tan, h2 * tan);
    let surface = SurfaceGeom::Cone(
        Cone::with_x_axis(pt(0.0, 0.0, 0.0), dir(0.0, 0.0, 1.0), dir(1.0, 0.0, 0.0), tan.atan())
            .unwrap(),
    );
    let moment = |n: i32| h2.powi(n) - h1.powi(n);
    let volume = PI * tan * tan * moment(3) / 3.0;
    let zc = 0.75 * moment(4) / moment(3);
    let area = PI * tan * (1.0 + tan * tan).sqrt() * moment(2) + PI * (r1 * r1 + r2 * r2);
    let izz = PI * tan.powi(4) * moment(5) / 10.0;
    let ixx = PI * (tan.powi(4) / 4.0 + tan * tan) * moment(5) / 5.0 - volume * zc * zc;
    for banded in [false, true] {
        let (topo, solid) = capped_wall(surface.clone(), (h1, r1), (h2, r2), banded);
        let m = topology_mass_properties(&topo, solid).unwrap();
        tight(m.volume, volume, "volume");
        tight(m.area, area, "area");
        tight(m.centroid.z, zc, "cz");
        tight(m.inertia[0][0], ixx, "ixx");
        tight(m.inertia[1][1], ixx, "iyy");
        tight(m.inertia[2][2], izz, "izz");
    }
}
