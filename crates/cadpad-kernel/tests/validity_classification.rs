use std::sync::Arc;

use cadpad_kernel::classification::{
    ClassificationError, Classifier, PointClass,
};
use cadpad_kernel::math::{Point2, Point3, Vector3};
use cadpad_kernel::surfaces::ParameterCurve;
use cadpad_kernel::tolerance::CONFUSION_TOLERANCE_MM;
use cadpad_kernel::topology::{
    PlanarSurface, Shape, SurfaceHandle, Topology,
};
use cadpad_kernel::validity::{
    PcurveBinding, ValidityChecker, ValidityCode, signed_shell_volume,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct PlateParts {
    topo: Topology,
    faces: Vec<Shape>,
    top_face: Shape,
    top_outer_edges: Vec<Shape>,
}

struct PlateFixture {
    topo: Topology,
    solid: Shape,
    shell: Shape,
    #[allow(dead_code)]
    faces: Vec<Shape>,
    top_face: Shape,
    top_outer_edges: Vec<Shape>,
}

fn add_vertices(topo: &mut Topology, points: &[Point3]) -> Vec<Shape> {
    points.iter().map(|point| topo.add_vertex(*point)).collect()
}

fn add_loop_edges(topo: &mut Topology, vertices: &[Shape]) -> Vec<Shape> {
    (0..vertices.len())
        .map(|index| {
            let next = (index + 1) % vertices.len();
            topo.add_line_edge(vertices[index], vertices[next]).unwrap()
        })
        .collect()
}

fn add_single_loop_face(
    topo: &mut Topology,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    edges: &[Shape],
) -> Shape {
    let surface: SurfaceHandle =
        Arc::new(PlanarSurface::new(origin, u_axis, v_axis).unwrap());
    let wire = topo.add_wire(edges).unwrap();
    topo.add_face(Some(surface), wire, &[]).unwrap()
}

/// 100 × 60 × 5 plate with a 10 × 10 through-hole. All faces carry planar
/// surfaces and every loop is oriented consistently with its surface normal.
fn add_plate_parts() -> PlateParts {
    let mut topo = Topology::new();

    let outer_bottom_pts = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(100.0, 0.0, 0.0),
        Point3::new(100.0, 60.0, 0.0),
        Point3::new(0.0, 60.0, 0.0),
    ];
    let outer_top_pts = [
        Point3::new(0.0, 0.0, 5.0),
        Point3::new(100.0, 0.0, 5.0),
        Point3::new(100.0, 60.0, 5.0),
        Point3::new(0.0, 60.0, 5.0),
    ];
    let hole_bottom_pts = [
        Point3::new(40.0, 20.0, 0.0),
        Point3::new(50.0, 20.0, 0.0),
        Point3::new(50.0, 30.0, 0.0),
        Point3::new(40.0, 30.0, 0.0),
    ];
    let hole_top_pts = [
        Point3::new(40.0, 20.0, 5.0),
        Point3::new(50.0, 20.0, 5.0),
        Point3::new(50.0, 30.0, 5.0),
        Point3::new(40.0, 30.0, 5.0),
    ];

    let outer_bottom = add_vertices(&mut topo, &outer_bottom_pts);
    let outer_top = add_vertices(&mut topo, &outer_top_pts);
    let hole_bottom = add_vertices(&mut topo, &hole_bottom_pts);
    let hole_top = add_vertices(&mut topo, &hole_top_pts);

    let outer_bottom_edges = add_loop_edges(&mut topo, &outer_bottom);
    let outer_top_edges = add_loop_edges(&mut topo, &outer_top);
    let hole_bottom_edges = add_loop_edges(&mut topo, &hole_bottom);
    let hole_top_edges = add_loop_edges(&mut topo, &hole_top);

    let outer_vertical: Vec<Shape> = (0..4)
        .map(|index| {
            topo.add_line_edge(outer_bottom[index], outer_top[index])
                .unwrap()
        })
        .collect();
    let hole_vertical: Vec<Shape> = (0..4)
        .map(|index| {
            topo.add_line_edge(hole_bottom[index], hole_top[index])
                .unwrap()
        })
        .collect();

    let top_outer_wire = topo.add_wire(&outer_top_edges).unwrap();
    let top_inner_edges = [
        hole_top_edges[3].reversed(),
        hole_top_edges[2].reversed(),
        hole_top_edges[1].reversed(),
        hole_top_edges[0].reversed(),
    ];
    let top_inner_wire = topo.add_wire(&top_inner_edges).unwrap();

    let bottom_outer_edges = [
        outer_bottom_edges[3].reversed(),
        outer_bottom_edges[2].reversed(),
        outer_bottom_edges[1].reversed(),
        outer_bottom_edges[0].reversed(),
    ];
    let bottom_outer_wire = topo.add_wire(&bottom_outer_edges).unwrap();
    let bottom_inner_wire = topo.add_wire(&hole_bottom_edges).unwrap();

    let top_surface: SurfaceHandle = Arc::new(
        PlanarSurface::new(Point3::new(0.0, 0.0, 5.0), Vector3::X, Vector3::Y)
            .unwrap(),
    );
    let bottom_surface: SurfaceHandle = Arc::new(
        PlanarSurface::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::X,
            Vector3::new(0.0, -1.0, 0.0),
        )
        .unwrap(),
    );

    let mut faces = Vec::new();
    let top_face = topo
        .add_face(Some(top_surface), top_outer_wire, &[top_inner_wire])
        .unwrap();
    faces.push(top_face);
    let bottom_face = topo
        .add_face(Some(bottom_surface), bottom_outer_wire, &[bottom_inner_wire])
        .unwrap();
    faces.push(bottom_face);

    let outer_side_loops = [
        [
            outer_bottom_edges[0],
            outer_vertical[1],
            outer_top_edges[0].reversed(),
            outer_vertical[0].reversed(),
        ],
        [
            outer_bottom_edges[1],
            outer_vertical[2],
            outer_top_edges[1].reversed(),
            outer_vertical[1].reversed(),
        ],
        [
            outer_bottom_edges[2],
            outer_vertical[3],
            outer_top_edges[2].reversed(),
            outer_vertical[2].reversed(),
        ],
        [
            outer_bottom_edges[3],
            outer_vertical[0],
            outer_top_edges[3].reversed(),
            outer_vertical[3].reversed(),
        ],
    ];
    let outer_side_frames = [
        (
            Point3::new(0.0, 0.0, 0.0),
            Vector3::X,
            Vector3::Z,
        ),
        (
            Point3::new(100.0, 0.0, 0.0),
            Vector3::Y,
            Vector3::Z,
        ),
        (
            Point3::new(100.0, 60.0, 0.0),
            Vector3::new(-1.0, 0.0, 0.0),
            Vector3::Z,
        ),
        (
            Point3::new(0.0, 60.0, 0.0),
            Vector3::new(0.0, -1.0, 0.0),
            Vector3::Z,
        ),
    ];
    for (loop_edges, (origin, u, v)) in outer_side_loops.iter().zip(outer_side_frames) {
        faces.push(add_single_loop_face(&mut topo, origin, u, v, loop_edges));
    }

    let inner_side_loops = [
        [
            hole_bottom_edges[0].reversed(),
            hole_vertical[0],
            hole_top_edges[0],
            hole_vertical[1].reversed(),
        ],
        [
            hole_bottom_edges[1].reversed(),
            hole_vertical[1],
            hole_top_edges[1],
            hole_vertical[2].reversed(),
        ],
        [
            hole_bottom_edges[2].reversed(),
            hole_vertical[2],
            hole_top_edges[2],
            hole_vertical[3].reversed(),
        ],
        [
            hole_bottom_edges[3].reversed(),
            hole_vertical[3],
            hole_top_edges[3],
            hole_vertical[0].reversed(),
        ],
    ];
    let inner_side_frames = [
        (
            Point3::new(50.0, 20.0, 0.0),
            Vector3::new(-1.0, 0.0, 0.0),
            Vector3::Z,
        ),
        (
            Point3::new(50.0, 30.0, 0.0),
            Vector3::new(0.0, -1.0, 0.0),
            Vector3::Z,
        ),
        (
            Point3::new(40.0, 30.0, 0.0),
            Vector3::X,
            Vector3::Z,
        ),
        (
            Point3::new(40.0, 20.0, 0.0),
            Vector3::Y,
            Vector3::Z,
        ),
    ];
    for (loop_edges, (origin, u, v)) in inner_side_loops.iter().zip(inner_side_frames) {
        faces.push(add_single_loop_face(&mut topo, origin, u, v, loop_edges));
    }

    PlateParts {
        topo,
        faces,
        top_face,
        top_outer_edges: outer_top_edges,
    }
}

fn finish_plate(mut parts: PlateParts) -> PlateFixture {
    let shell = parts.topo.add_shell(&parts.faces).unwrap();
    let solid = parts.topo.add_solid(&[shell]).unwrap();
    PlateFixture {
        topo: parts.topo,
        solid,
        shell,
        faces: parts.faces,
        top_face: parts.top_face,
        top_outer_edges: parts.top_outer_edges,
    }
}

fn build_plate() -> PlateFixture {
    finish_plate(add_plate_parts())
}

fn add_box_face(
    topo: &mut Topology,
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    edges: &[Shape],
    inward: bool,
) -> Shape {
    let (u, v) = if inward {
        (v_axis, u_axis)
    } else {
        (u_axis, v_axis)
    };
    let surface: SurfaceHandle =
        Arc::new(PlanarSurface::new(origin, u, v).unwrap());
    let loop_edges: Vec<Shape> = if inward {
        edges
            .iter()
            .rev()
            .map(|edge| edge.reversed())
            .collect()
    } else {
        edges.to_vec()
    };
    let wire = topo.add_wire(&loop_edges).unwrap();
    topo.add_face(Some(surface), wire, &[]).unwrap()
}

/// Add an axis-aligned box shell. `inward = true` orients all faces inward so
/// the shell has negative signed volume (a void representation).
fn add_box_shell(topo: &mut Topology, min: Point3, max: Point3, inward: bool) -> Shape {
    let (x0, y0, z0) = (min.x, min.y, min.z);
    let (x1, y1, z1) = (max.x, max.y, max.z);
    let points = [
        Point3::new(x0, y0, z0),
        Point3::new(x1, y0, z0),
        Point3::new(x1, y1, z0),
        Point3::new(x0, y1, z0),
        Point3::new(x0, y0, z1),
        Point3::new(x1, y0, z1),
        Point3::new(x1, y1, z1),
        Point3::new(x0, y1, z1),
    ];
    let v: Vec<Shape> = points.iter().map(|point| topo.add_vertex(*point)).collect();
    let eb01 = topo.add_line_edge(v[0], v[1]).unwrap();
    let eb12 = topo.add_line_edge(v[1], v[2]).unwrap();
    let eb23 = topo.add_line_edge(v[2], v[3]).unwrap();
    let eb30 = topo.add_line_edge(v[3], v[0]).unwrap();
    let et01 = topo.add_line_edge(v[4], v[5]).unwrap();
    let et12 = topo.add_line_edge(v[5], v[6]).unwrap();
    let et23 = topo.add_line_edge(v[6], v[7]).unwrap();
    let et30 = topo.add_line_edge(v[7], v[4]).unwrap();
    let ev0 = topo.add_line_edge(v[0], v[4]).unwrap();
    let ev1 = topo.add_line_edge(v[1], v[5]).unwrap();
    let ev2 = topo.add_line_edge(v[2], v[6]).unwrap();
    let ev3 = topo.add_line_edge(v[3], v[7]).unwrap();

    let mut faces = Vec::with_capacity(6);
    faces.push(add_box_face(
        topo,
        Point3::new(x0, y0, z0),
        Vector3::X,
        Vector3::new(0.0, -1.0, 0.0),
        &[eb30.reversed(), eb23.reversed(), eb12.reversed(), eb01.reversed()],
        inward,
    ));
    faces.push(add_box_face(
        topo,
        Point3::new(x0, y0, z1),
        Vector3::X,
        Vector3::Y,
        &[et01, et12, et23, et30],
        inward,
    ));
    faces.push(add_box_face(
        topo,
        Point3::new(x0, y0, z0),
        Vector3::X,
        Vector3::Z,
        &[eb01, ev1, et01.reversed(), ev0.reversed()],
        inward,
    ));
    faces.push(add_box_face(
        topo,
        Point3::new(x1, y0, z0),
        Vector3::Y,
        Vector3::Z,
        &[eb12, ev2, et12.reversed(), ev1.reversed()],
        inward,
    ));
    faces.push(add_box_face(
        topo,
        Point3::new(x1, y1, z0),
        Vector3::new(-1.0, 0.0, 0.0),
        Vector3::Z,
        &[eb23, ev3, et23.reversed(), ev2.reversed()],
        inward,
    ));
    faces.push(add_box_face(
        topo,
        Point3::new(x0, y1, z0),
        Vector3::new(0.0, -1.0, 0.0),
        Vector3::Z,
        &[eb30, ev0, et30.reversed(), ev3.reversed()],
        inward,
    ));
    topo.add_shell(&faces).unwrap()
}

fn build_box_solid(topo: &mut Topology, min: Point3, max: Point3) -> Shape {
    let shell = add_box_shell(topo, min, max, false);
    topo.add_solid(&[shell]).unwrap()
}

// ---------------------------------------------------------------------------
// T5 validity tests
// ---------------------------------------------------------------------------

#[test]
fn valid_plate_passes_validity_with_and_without_pcurves() {
    let plate = build_plate();
    assert!(ValidityChecker::new(&plate.topo).validate().is_ok());
    assert!(cadpad_kernel::validity::validate_topology(&plate.topo).is_ok());
    let volume = signed_shell_volume(&plate.topo, plate.shell);
    assert!(
        (volume - 29_500.0).abs() < 1e-6,
        "plate volume {volume} should be 100*60*5 - 10*10*5"
    );

    // A consistent pcurve on the top outer edge matches the 3D line.
    let edge = plate.top_outer_edges[0];
    let binding = PcurveBinding::new(
        plate.top_face.id(),
        edge.id(),
        ParameterCurve::line(Point2::new(0.0, 0.0), Point2::new(100.0, 0.0)),
    );
    let bindings = [binding];
    let checker = ValidityChecker::with_pcurves(&plate.topo, &bindings);
    assert!(checker.validate().is_ok());
}

#[test]
fn open_shell_reports_edge_use_count() {
    let mut parts = add_plate_parts();
    // Drop the top face: boundary edges of the remaining faces are used once.
    let open_faces = parts.faces[1..].to_vec();
    let shell = parts.topo.add_shell(&open_faces).unwrap();
    let solid = parts.topo.add_solid(&[shell]).unwrap();
    let failure = ValidityChecker::new(&parts.topo)
        .validate()
        .expect_err("open shell must fail");
    assert_eq!(failure.code, ValidityCode::EdgeUseCount);
    assert!(!failure.entities.is_empty());
    let _ = solid;
}

#[test]
fn flipped_face_reports_outer_loop_orientation() {
    let mut parts = add_plate_parts();
    let mut faces = parts.faces.clone();
    faces[0] = faces[0].reversed();
    let shell = parts.topo.add_shell(&faces).unwrap();
    let solid = parts.topo.add_solid(&[shell]).unwrap();
    let failure = ValidityChecker::new(&parts.topo)
        .validate()
        .expect_err("flipped face must fail");
    assert_eq!(failure.code, ValidityCode::OuterLoopNotCcw);
    assert!(failure.entities.contains(&parts.top_face.id()));
    let _ = solid;
}

#[test]
fn edge_used_three_times_reports_edge_use_count() {
    let mut parts = add_plate_parts();
    let shared_edge = parts.top_outer_edges[0];
    let (start, end) = parts.topo.edge_vertices(shared_edge).unwrap();
    let apex = parts.topo.add_vertex(Point3::new(50.0, -10.0, 5.0));
    let side_a = parts.topo.add_line_edge(end, apex).unwrap();
    let side_b = parts.topo.add_line_edge(apex, start).unwrap();
    let triangle = add_single_loop_face(
        &mut parts.topo,
        Point3::new(0.0, 0.0, 5.0),
        Vector3::X,
        Vector3::new(0.0, -1.0, 0.0),
        &[shared_edge, side_a, side_b],
    );
    let mut faces = parts.faces.clone();
    faces.push(triangle);
    let shell = parts.topo.add_shell(&faces).unwrap();
    let solid = parts.topo.add_solid(&[shell]).unwrap();
    let failure = ValidityChecker::new(&parts.topo)
        .validate()
        .expect_err("edge used three times must fail");
    assert_eq!(failure.code, ValidityCode::EdgeUseCount);
    assert_eq!(failure.entities[0], shared_edge.id());
    let _ = solid;
}

#[test]
fn displaced_pcurve_reports_pcurve_mismatch() {
    let plate = build_plate();
    let edge = plate.top_outer_edges[0];
    // Move the pcurve 1e-3 mm off the 3D edge in the plane's v direction.
    let binding = PcurveBinding::new(
        plate.top_face.id(),
        edge.id(),
        ParameterCurve::line(
            Point2::new(0.0, 0.001),
            Point2::new(100.0, 0.001),
        ),
    );
    let bindings = [binding];
    let checker = ValidityChecker::with_pcurves(&plate.topo, &bindings);
    let failure = checker
        .validate()
        .expect_err("displaced pcurve must fail");
    assert_eq!(failure.code, ValidityCode::PcurveMismatch);
    assert_eq!(failure.entities, vec![plate.top_face.id(), edge.id()]);
}

#[test]
fn bow_tie_loop_reports_face_self_intersection() {
    let mut topo = Topology::new();
    let points = [
        Point3::new(0.0, 1.0, 0.0),
        Point3::new(2.0, 0.0, 0.0),
        Point3::new(2.0, 2.0, 0.0),
        Point3::new(0.0, 0.0, 0.0),
    ];
    let vertices = add_vertices(&mut topo, &points);
    let edges = add_loop_edges(&mut topo, &vertices);
    let surface: SurfaceHandle = Arc::new(
        PlanarSurface::new(Point3::new(0.0, 0.0, 0.0), Vector3::X, Vector3::Y)
            .unwrap(),
    );
    let wire = topo.add_wire(&edges).unwrap();
    let face = topo.add_face(Some(surface), wire, &[]).unwrap();
    let failure = ValidityChecker::new(&topo)
        .validate()
        .expect_err("bow-tie face must fail");
    assert_eq!(failure.code, ValidityCode::FaceSelfIntersection);
    assert_eq!(failure.entities, vec![face.id()]);
}

#[test]
fn intersecting_shells_report_shell_intersection() {
    let mut topo = Topology::new();
    let first = add_box_shell(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let second = add_box_shell(
        &mut topo,
        Point3::new(5.0, 5.0, 5.0),
        Point3::new(15.0, 15.0, 15.0),
        false,
    );
    let solid_a = topo.add_solid(&[first]).unwrap();
    let solid_b = topo.add_solid(&[second]).unwrap();
    let failure = ValidityChecker::new(&topo)
        .validate()
        .expect_err("intersecting shells must fail");
    assert_eq!(failure.code, ValidityCode::ShellIntersection);
    assert!(failure.entities.contains(&first.id()));
    assert!(failure.entities.contains(&second.id()));
    let _ = (solid_a, solid_b);
}

#[test]
fn valid_box_and_void_solid_pass() {
    let mut topo = Topology::new();
    let shell = add_box_shell(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let outer_solid = topo.add_solid(&[shell]).unwrap();
    assert!(ValidityChecker::new(&topo).validate().is_ok());
    let _ = outer_solid;

    let mut void_topo = Topology::new();
    let outer = add_box_shell(
        &mut void_topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let inner = add_box_shell(
        &mut void_topo,
        Point3::new(2.0, 2.0, 2.0),
        Point3::new(8.0, 8.0, 8.0),
        true,
    );
    let inner_volume = signed_shell_volume(&void_topo, inner);
    assert!(
        (inner_volume + 216.0).abs() < 1e-6,
        "void shell volume {inner_volume} should be -6^3"
    );
    let solid = void_topo.add_solid(&[outer, inner]).unwrap();
    assert!(ValidityChecker::new(&void_topo).validate().is_ok());
    let _ = solid;
}

#[test]
fn wrongly_oriented_void_reports_void_non_negative_volume() {
    let mut topo = Topology::new();
    let outer = add_box_shell(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let inner_positive = add_box_shell(
        &mut topo,
        Point3::new(2.0, 2.0, 2.0),
        Point3::new(8.0, 8.0, 8.0),
        false,
    );
    let solid = topo.add_solid(&[outer, inner_positive]).unwrap();
    let failure = ValidityChecker::new(&topo)
        .validate()
        .expect_err("positive void must fail");
    assert_eq!(failure.code, ValidityCode::VoidNonNegativeVolume);
    assert!(failure.entities.contains(&inner_positive.id()));
    let _ = solid;
}

#[test]
fn reversed_shell_reports_non_positive_volume() {
    let mut topo = Topology::new();
    let shell = add_box_shell(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let solid = topo.add_solid(&[shell.reversed()]).unwrap();
    let failure = ValidityChecker::new(&topo)
        .validate()
        .expect_err("negative volume solid must fail");
    assert_eq!(failure.code, ValidityCode::NonPositiveVolume);
    assert!(failure.entities.contains(&shell.id()));
    let _ = solid;
}

// ---------------------------------------------------------------------------
// T7 classification tests
// ---------------------------------------------------------------------------

#[test]
fn face_classification_handles_holes_and_boundary() {
    let plate = build_plate();
    let classifier = Classifier::new(&plate.topo);
    let top = plate.top_face;

    let inside = Point3::new(20.0, 20.0, 5.0);
    assert_eq!(
        classifier.classify_point_in_face(top, inside).unwrap(),
        PointClass::Inside
    );
    assert_eq!(
        classifier
            .classify_point_in_face(top, Point3::new(45.0, 25.0, 5.0))
            .unwrap(),
        PointClass::Outside,
        "hole centre is outside the trimmed face"
    );
    assert_eq!(
        classifier
            .classify_point_in_face(top, Point3::new(40.0, 25.0, 5.0))
            .unwrap(),
        PointClass::Boundary,
        "hole rim is boundary"
    );
    assert_eq!(
        classifier
            .classify_point_in_face(top, Point3::new(0.0, 10.0, 5.0))
            .unwrap(),
        PointClass::Boundary
    );
    assert_eq!(
        classifier
            .classify_point_in_face(top, Point3::new(10.0, 10.0, 6.0))
            .unwrap(),
        PointClass::Outside
    );
    // Tolerance band around the plane and around hole edges.
    assert_eq!(
        classifier
            .classify_point_in_face(
                top,
                Point3::new(10.0, 10.0, 5.0 + 0.5 * CONFUSION_TOLERANCE_MM)
            )
            .unwrap(),
        PointClass::Boundary
    );
    assert_eq!(
        classifier
            .classify_point_in_face(top, Point3::new(10.0, 10.0, 5.0 + 2.0 * CONFUSION_TOLERANCE_MM))
            .unwrap(),
        PointClass::Outside
    );
    assert_eq!(
        classifier
            .classify_point_in_face(
                top,
                Point3::new(
                    40.0 + 0.5 * CONFUSION_TOLERANCE_MM,
                    25.0,
                    5.0
                )
            )
            .unwrap(),
        PointClass::Boundary
    );

    // A side face interior is inside the trimmed face itself.
    let side_face = plate.faces[7]; // inner side at x = 50
    assert_eq!(
        classifier
            .classify_point_in_face(side_face, Point3::new(50.0, 25.0, 2.5))
            .unwrap(),
        PointClass::Inside
    );
}

#[test]
fn solid_classification_plate_with_hole() {
    let plate = build_plate();
    let classifier = Classifier::new(&plate.topo);

    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(10.0, 10.0, 2.5))
            .unwrap(),
        PointClass::Inside
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(45.0, 25.0, 2.5))
            .unwrap(),
        PointClass::Outside,
        "centre of through-hole is outside material"
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(-1.0, 10.0, 2.5))
            .unwrap(),
        PointClass::Outside
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(20.0, 20.0, 5.0))
            .unwrap(),
        PointClass::Boundary
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(50.0, 25.0, 2.5))
            .unwrap(),
        PointClass::Boundary
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(plate.solid, Point3::new(40.0, 25.0, 5.0))
            .unwrap(),
        PointClass::Boundary
    );
}

#[test]
fn solid_classification_void() {
    let mut topo = Topology::new();
    let outer = add_box_shell(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        false,
    );
    let inner = add_box_shell(
        &mut topo,
        Point3::new(3.0, 3.0, 3.0),
        Point3::new(7.0, 7.0, 7.0),
        true,
    );
    let solid = topo.add_solid(&[outer, inner]).unwrap();
    let classifier = Classifier::new(&topo);
    assert_eq!(
        classifier
            .classify_point_in_solid(solid, Point3::new(1.0, 1.0, 1.0))
            .unwrap(),
        PointClass::Inside
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(solid, Point3::new(5.0, 5.0, 5.0))
            .unwrap(),
        PointClass::Outside,
        "void interior is outside the solid material"
    );
    assert_eq!(
        classifier
            .classify_point_in_solid(solid, Point3::new(3.0, 5.0, 5.0))
            .unwrap(),
        PointClass::Boundary
    );
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn next_unit(state: &mut u64) -> f64 {
    (xorshift64(state) >> 11) as f64 / (1u64 << 53) as f64
}

#[test]
fn random_points_match_analytic_box_and_plate() {
    let plate = build_plate();
    let plate_classifier = Classifier::new(&plate.topo);
    let band = CONFUSION_TOLERANCE_MM;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut checked = 0usize;
    for _ in 0..100_000 {
        let x = -5.0 + 110.0 * next_unit(&mut state);
        let y = -5.0 + 70.0 * next_unit(&mut state);
        let z = -2.0 + 9.0 * next_unit(&mut state);
        let point = Point3::new(x, y, z);

        let near_plane = z.abs() <= band || (z - 5.0).abs() <= band;
        let near_outer = x.abs() <= band
            || (x - 100.0).abs() <= band
            || y.abs() <= band
            || (y - 60.0).abs() <= band;
        let near_hole_wall = (((x - 40.0).abs() <= band || (x - 50.0).abs() <= band)
            && y >= 20.0 - band
            && y <= 30.0 + band)
            || (((y - 20.0).abs() <= band || (y - 30.0).abs() <= band)
                && x >= 40.0 - band
                && x <= 50.0 + band);
        if near_plane || near_outer || near_hole_wall {
            continue;
        }
        let in_outer =
            x >= 0.0 && x <= 100.0 && y >= 0.0 && y <= 60.0 && z >= 0.0 && z <= 5.0;
        let in_hole =
            x >= 40.0 && x <= 50.0 && y >= 20.0 && y <= 30.0 && z >= 0.0 && z <= 5.0;
        let expected = if in_outer && !in_hole {
            PointClass::Inside
        } else {
            PointClass::Outside
        };
        let actual = plate_classifier
            .classify_point_in_solid(plate.solid, point)
            .unwrap();
        assert_eq!(
            actual, expected,
            "plate mismatch at ({x}, {y}, {z})"
        );
        checked += 1;
    }
    assert!(checked > 90_000, "expected dense random coverage, got {checked}");

    let mut topo = Topology::new();
    let solid = build_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
    );
    let box_classifier = Classifier::new(&topo);
    let mut box_checked = 0usize;
    for _ in 0..20_000 {
        let x = -2.0 + 14.0 * next_unit(&mut state);
        let y = -2.0 + 14.0 * next_unit(&mut state);
        let z = -2.0 + 14.0 * next_unit(&mut state);
        if x.abs() <= band
            || (x - 10.0).abs() <= band
            || y.abs() <= band
            || (y - 10.0).abs() <= band
            || z.abs() <= band
            || (z - 10.0).abs() <= band
        {
            continue;
        }
        let expected = if x >= 0.0
            && x <= 10.0
            && y >= 0.0
            && y <= 10.0
            && z >= 0.0
            && z <= 10.0
        {
            PointClass::Inside
        } else {
            PointClass::Outside
        };
        let actual = box_classifier
            .classify_point_in_solid(solid, Point3::new(x, y, z))
            .unwrap();
        assert_eq!(actual, expected, "box mismatch at ({x}, {y}, {z})");
        box_checked += 1;
    }
    assert!(box_checked > 15_000);
}

#[test]
fn rays_through_vertices_are_retried() {
    let mut topo = Topology::new();
    let solid = build_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
    );
    let classifier = Classifier::new(&topo);

    let inside = Point3::new(5.0, 5.0, 5.0);
    let to_vertex = Point3::new(0.0, 0.0, 0.0) - inside;
    assert_eq!(
        classifier
            .classify_point_in_solid_with_direction(solid, inside, to_vertex)
            .unwrap(),
        PointClass::Inside
    );

    let outside = Point3::new(15.0, 15.0, 15.0);
    let through_box = Point3::new(0.0, 0.0, 0.0) - outside;
    assert_eq!(
        classifier
            .classify_point_in_solid_with_direction(solid, outside, through_box)
            .unwrap(),
        PointClass::Outside
    );

    // A ray through a box edge.
    assert_eq!(
        classifier
            .classify_point_in_solid_with_direction(
                solid,
                inside,
                Vector3::new(1.0, 1.0, 0.0)
            )
            .unwrap(),
        PointClass::Inside
    );

    // With a single attempt the vertex ray must report ambiguity explicitly.
    let strict = Classifier::new(&topo).with_max_ray_attempts(1);
    assert_eq!(
        strict.classify_point_in_solid_with_direction(solid, inside, to_vertex),
        Err(ClassificationError::AmbiguousRay)
    );

    let plate = build_plate();
    let plate_classifier = Classifier::new(&plate.topo);
    let inside_material = Point3::new(10.0, 10.0, 2.5);
    let to_corner = Point3::new(0.0, 0.0, 0.0) - inside_material;
    assert_eq!(
        plate_classifier
            .classify_point_in_solid_with_direction(
                plate.solid,
                inside_material,
                to_corner
            )
            .unwrap(),
        PointClass::Inside
    );
    let in_hole = Point3::new(45.0, 25.0, 2.5);
    let to_hole_corner = Point3::new(40.0, 20.0, 0.0) - in_hole;
    assert_eq!(
        plate_classifier
            .classify_point_in_solid_with_direction(
                plate.solid,
                in_hole,
                to_hole_corner
            )
            .unwrap(),
        PointClass::Outside
    );
}
