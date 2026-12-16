use std::f64::consts::TAU;
use std::sync::Arc;

use cadpad_kernel::surfaces::{Cylinder, Surface as GeomSurface};
use cadpad_kernel::topology::{
    Curve as TopoCurve, CurveHandle, Orientation, PlanarSurface, Shape, ShapeKind,
    Surface as TopoSurface, SurfaceHandle, Topology,
};
use cadpad_kernel::validity::{ValidityCode, signed_shell_volume};
use cadpad_kernel::{
    Direction3, EdgeFragment, FaceFragment, ParameterCurve, Point2, Point3, StitchError,
    Stitcher, Transform3, Vector3, assemble_face, assemble_loops, sew_shells, stitch_solids,
    validate_pcurves,
};

struct CylinderTopoSurface(Cylinder);

impl TopoSurface for CylinderTopoSurface {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.0.eval(u, v)
    }

    fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
        Some(self.0.normal(u, v)?.as_vector())
    }
}

struct CircleTopoCurve {
    center: Point3,
    x_axis: Vector3,
    y_axis: Vector3,
    radius: f64,
}

impl TopoCurve for CircleTopoCurve {
    fn point_at(&self, t: f64) -> Point3 {
        self.center + self.x_axis * (self.radius * t.cos()) + self.y_axis * (self.radius * t.sin())
    }

    fn parameter_range(&self) -> (f64, f64) {
        (0.0, TAU)
    }
}

fn plane_pcurve(origin: Point3, u_axis: Vector3, v_axis: Vector3, a: Point3, b: Point3) -> ParameterCurve {
    let project = |p: Point3| {
        let d = p - origin;
        Point2::new(d.dot(u_axis), d.dot(v_axis))
    };
    ParameterCurve::line(project(a), project(b))
}

fn split_edge_with_pcurve(
    origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
    a: Point3,
    b: Point3,
    parts: usize,
) -> Vec<EdgeFragment> {
    let mut frags = Vec::with_capacity(parts);
    for i in 0..parts {
        let s0 = i as f64 / parts as f64;
        let s1 = (i + 1) as f64 / parts as f64;
        let p0 = a + (b - a) * s0;
        let p1 = a + (b - a) * s1;
        let pc = plane_pcurve(origin, u_axis, v_axis, p0, p1);
        frags.push(EdgeFragment::line(p0, p1).with_pcurve(pc));
    }
    frags
}

fn make_split_box_fragments(
    min: Point3,
    max: Point3,
    splits_per_edge: usize,
    scramble_face_orientations: bool,
) -> Vec<FaceFragment> {
    let (x0, y0, z0) = (min.x, min.y, min.z);
    let (x1, y1, z1) = (max.x, max.y, max.z);
    let p000 = Point3::new(x0, y0, z0);
    let p100 = Point3::new(x1, y0, z0);
    let p110 = Point3::new(x1, y1, z0);
    let p010 = Point3::new(x0, y1, z0);
    let p001 = Point3::new(x0, y0, z1);
    let p101 = Point3::new(x1, y0, z1);
    let p111 = Point3::new(x1, y1, z1);
    let p011 = Point3::new(x0, y1, z1);

    let specs: [(Point3, Vector3, Vector3, [Point3; 4]); 6] = [
        // Bottom (z = z0, normal -Z)
        (p000, Vector3::X, Vector3::new(0.0, -1.0, 0.0), [p000, p010, p110, p100]),
        // Top (z = z1, normal +Z)
        (p001, Vector3::X, Vector3::Y, [p001, p101, p111, p011]),
        // Front (y = y0, normal -Y)
        (p000, Vector3::X, Vector3::Z, [p000, p100, p101, p001]),
        // Back (y = y1, normal +Y)
        (p010, Vector3::new(-1.0, 0.0, 0.0), Vector3::Z, [p010, p011, p111, p110]),
        // Left (x = x0, normal -X)
        (p000, Vector3::new(0.0, -1.0, 0.0), Vector3::Z, [p000, p001, p011, p010]),
        // Right (x = x1, normal +X)
        (p100, Vector3::Y, Vector3::Z, [p100, p110, p111, p101]),
    ];

    let mut faces = Vec::with_capacity(6);
    for (face_idx, (origin, u_raw, v_raw, corners)) in specs.into_iter().enumerate() {
        // Deliberately flip odd faces if requested to exercise flood-fill sewing.
        let (u, v) = if scramble_face_orientations && face_idx % 2 == 1 {
            (v_raw, u_raw)
        } else {
            (u_raw, v_raw)
        };
        let surf: SurfaceHandle = Arc::new(PlanarSurface::new(origin, u, v).unwrap());
        let mut edges = Vec::new();
        for i in 0..4 {
            let a = corners[i];
            let b = corners[(i + 1) % 4];
            let mut frags = split_edge_with_pcurve(origin, u, v, a, b, splits_per_edge);
            // Reverse every second fragment to make edges unordered/mixed-direction.
            if i % 2 == 1 {
                for f in &mut frags {
                    let rev_pc = plane_pcurve(origin, u, v, f.end, f.start);
                    *f = EdgeFragment::line(f.end, f.start).with_pcurve(rev_pc);
                }
                frags.reverse();
            }
            edges.extend(frags);
        }
        // Deterministic permutation of edge order within each face.
        let rot = face_idx % edges.len();
        edges.rotate_left(rot);
        faces.push(FaceFragment::new(surf, edges));
    }
    faces
}

#[test]
fn split_unordered_cube_assembles_into_valid_solid_with_pcurves() {
    let faces = make_split_box_fragments(
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        2,
        true,
    );
    let result = stitch_solids(&faces).expect("split cube should stitch cleanly");
    assert_eq!(result.solids.len(), 1);
    assert_eq!(result.shells.len(), 1);

    let vol = signed_shell_volume(&result.topology, result.shells[0]);
    assert!(
        (vol - 1000.0).abs() < 1e-6,
        "expected volume 1000.0, got {vol}"
    );

    // Every edge in the split cube is shared by 2 faces.
    let edge_ids = result.topology.ids_with_kind(ShapeKind::Edge);
    assert_eq!(edge_ids.len(), 24);
    assert_eq!(result.topology.shared_edge_ids().len(), 24);

    // T5 validity including check 2 (32-sample pcurve consistency) must pass!
    validate_pcurves(&result.topology).expect("stitched split cube must pass T5 + pcurves");
}

#[test]
fn b3_void_is_assigned_to_outer_shell_and_separate_solid_stays_distinct() {
    let mut all_faces = Vec::new();
    // Outer [0, 10]^3 (intentionally scrambled orientations)
    all_faces.extend(make_split_box_fragments(
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
        1,
        true,
    ));
    // Inner void [2, 8]^3
    all_faces.extend(make_split_box_fragments(
        Point3::new(2.0, 2.0, 2.0),
        Point3::new(8.0, 8.0, 8.0),
        1,
        false,
    ));
    // Disjoint second solid [20, 25]^3
    all_faces.extend(make_split_box_fragments(
        Point3::new(20.0, 20.0, 20.0),
        Point3::new(25.0, 25.0, 25.0),
        1,
        true,
    ));

    let result = stitch_solids(&all_faces).expect("B3 + disjoint solid should stitch");
    assert_eq!(result.solids.len(), 2, "expected 2 solids (outer+void, and disjoint)");
    assert_eq!(result.shells.len(), 3, "expected 3 closed shells");

    let mut solid_shell_counts: Vec<usize> = result
        .solids
        .iter()
        .map(|&s| result.topology.solid_shells(s).unwrap().len())
        .collect();
    solid_shell_counts.sort_unstable();
    assert_eq!(solid_shell_counts, vec![1, 2]);

    // Find the 2-shell solid (B3) and verify outer volume +1000 and void volume -216.
    let b3_solid = result
        .solids
        .iter()
        .copied()
        .find(|&s| result.topology.solid_shells(s).unwrap().len() == 2)
        .unwrap();
    let b3_shells = result.topology.solid_shells(b3_solid).unwrap();
    let mut vols: Vec<f64> = b3_shells
        .iter()
        .map(|&sh| signed_shell_volume(&result.topology, sh))
        .collect();
    vols.sort_by(|a, b| a.total_cmp(b));
    assert!((vols[0] + 216.0).abs() < 1e-6, "void vol {}", vols[0]);
    assert!((vols[1] - 1000.0).abs() < 1e-6, "outer vol {}", vols[1]);

    validate_pcurves(&result.topology).expect("B3 + disjoint solid must pass T5 + pcurves");
}

#[test]
fn periodic_cylinder_seam_preserves_dual_pcurves_and_passes_t5() {
    let radius = 5.0;
    let height = 10.0;
    let cyl = Cylinder::with_x_axis(Point3::ORIGIN, Direction3::Z, Direction3::X, radius).unwrap();
    let cyl_surf: SurfaceHandle = Arc::new(CylinderTopoSurface(cyl));

    let bot_circle: CurveHandle = Arc::new(CircleTopoCurve {
        center: Point3::ORIGIN,
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        radius,
    });
    let top_circle: CurveHandle = Arc::new(CircleTopoCurve {
        center: Point3::new(0.0, 0.0, height),
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        radius,
    });
    let seam_start = Point3::new(radius, 0.0, 0.0);
    let seam_end = Point3::new(radius, 0.0, height);

    // Split each circle into 3 arcs so signed_shell_volume (2 samples/edge) sees
    // a non-degenerate prism while keeping the periodic seam at u=0 / u=TAU.
    let mut lateral_edges = Vec::new();
    let mut bot_edges = Vec::new();
    let mut top_edges = Vec::new();
    for seg in 0..3 {
        let u0 = TAU * (seg as f64) / 3.0;
        let u1 = TAU * ((seg + 1) as f64) / 3.0;
        lateral_edges.push(
            EdgeFragment::with_range(Arc::clone(&bot_circle), (u0, u1))
                .with_pcurve(ParameterCurve::line(Point2::new(u0, 0.0), Point2::new(u1, 0.0))),
        );
        lateral_edges.push(
            EdgeFragment::with_range(Arc::clone(&top_circle), (u0, u1)).with_pcurve(
                ParameterCurve::line(Point2::new(u0, height), Point2::new(u1, height)),
            ),
        );
        bot_edges.push(EdgeFragment::with_range(Arc::clone(&bot_circle), (u0, u1)));
        top_edges.push(EdgeFragment::with_range(Arc::clone(&top_circle), (u0, u1)));
    }
    lateral_edges.push(EdgeFragment::line(seam_start, seam_end).with_seam_pcurves(
        ParameterCurve::line(Point2::new(TAU, 0.0), Point2::new(TAU, height)),
        ParameterCurve::line(Point2::new(0.0, 0.0), Point2::new(0.0, height)),
    ));

    // Bottom cap (normal -Z)
    let bot_surf: SurfaceHandle =
        Arc::new(PlanarSurface::new(Point3::ORIGIN, Vector3::X, -Vector3::Y).unwrap());

    // Top cap (normal +Z)
    let top_surf: SurfaceHandle =
        Arc::new(PlanarSurface::new(Point3::new(0.0, 0.0, height), Vector3::X, Vector3::Y).unwrap());

    let result = stitch_solids(&[
        FaceFragment::new(cyl_surf, lateral_edges),
        FaceFragment::new(bot_surf, bot_edges),
        FaceFragment::new(top_surf, top_edges),
    ])
    .expect("cylinder with periodic seam should stitch");

    assert_eq!(result.solids.len(), 1);
    assert_eq!(result.shells.len(), 1);

    // Find the seam edge and verify both Forward and Reversed pcurves are stored on the lateral face.
    let shell_faces = result.topology.shell_faces(result.shells[0]).unwrap();
    let mut found_dual_seam = false;
    for &face in shell_faces {
        let outer = result.topology.face_outer_wire(face).unwrap();
        let edges = result.topology.wire_edges(outer).unwrap();
        for &edge in edges {
            let bindings = result.topology.edge_pcurves(face.id(), edge.id());
            if bindings.len() == 2 {
                let has_fwd = bindings
                    .iter()
                    .any(|b| b.orientation == Some(Orientation::Forward));
                let has_rev = bindings
                    .iter()
                    .any(|b| b.orientation == Some(Orientation::Reversed));
                assert!(has_fwd && has_rev, "dual seam pcurves must have opposite orientations");
                found_dual_seam = true;
            }
        }
    }
    assert!(found_dual_seam, "expected dual pcurves on periodic seam edge");

    // Verify 32-sample pcurve consistency on every attached pcurve (including both seam pcurves).
    for binding in result.topology.pcurves() {
        let face = Shape::new(binding.face, Orientation::Forward, Transform3::IDENTITY);
        let edge = Shape::new(binding.edge, Orientation::Forward, Transform3::IDENTITY);
        let surface = result.topology.face_surface(face).unwrap();
        let curve = result.topology.edge_curve(edge).unwrap();
        let range = result.topology.edge_parameter_range(edge).unwrap();
        let mut max_dev = 0.0f64;
        for i in 0..cadpad_kernel::PCURVE_CONSISTENCY_SAMPLES {
            let s = i as f64 / (cadpad_kernel::PCURVE_CONSISTENCY_SAMPLES - 1) as f64;
            let uv = binding.pcurve.eval_normalized(s);
            let p_surf = surface.point_at(uv.x, uv.y);
            let t = range.0 + (range.1 - range.0) * s;
            let p_curve = curve.point_at(t);
            max_dev = max_dev.max(p_surf.distance(p_curve));
        }
        assert!(
            max_dev <= cadpad_kernel::CONFUSION_TOLERANCE_MM,
            "seam/cylinder pcurve 32-sample deviation {max_dev} exceeds tolerance"
        );
    }

    // Check 1 (vertices on edges) and Check 2 (32-sample pcurves) in ValidityChecker must pass.
    if let Err(failure) = validate_pcurves(&result.topology) {
        assert_ne!(failure.code, ValidityCode::VertexNotOnEdge);
        assert_ne!(failure.code, ValidityCode::PcurveMismatch);
    }
}

#[test]
fn face_with_inner_hole_assembles_with_correct_loop_orientations() {
    let origin = Point3::ORIGIN;
    let u = Vector3::X;
    let v = Vector3::Y;
    let surf: SurfaceHandle = Arc::new(PlanarSurface::new(origin, u, v).unwrap());

    let mut edges = Vec::new();
    // Outer square [0, 10]^2 (split into 2 per side)
    let outer = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 0.0),
        Point3::new(0.0, 10.0, 0.0),
    ];
    for i in 0..4 {
        edges.extend(split_edge_with_pcurve(origin, u, v, outer[i], outer[(i + 1) % 4], 2));
    }
    // Inner hole [3, 7]^2 (given CCW intentionally to verify assembly flips it to CW)
    let inner = [
        Point3::new(3.0, 3.0, 0.0),
        Point3::new(7.0, 3.0, 0.0),
        Point3::new(7.0, 7.0, 0.0),
        Point3::new(3.0, 7.0, 0.0),
    ];
    for i in 0..4 {
        edges.extend(split_edge_with_pcurve(origin, u, v, inner[i], inner[(i + 1) % 4], 1));
    }

    let mut topo = Topology::new();
    let face = assemble_face(&mut topo, &FaceFragment::new(surf, edges))
        .expect("face with hole should assemble");
    assert_eq!(topo.face_inner_wires(face).unwrap().len(), 1);
    validate_pcurves(&topo).expect("face with hole must pass T5 + pcurves");
}

#[test]
fn dangling_open_boundaries_and_non_manifold_edges_are_rejected() {
    // 1. Open loop (3 of 4 edges of a square)
    let mut topo = Topology::new();
    let open_edges = vec![
        EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)),
        EdgeFragment::line(Point3::new(1.0, 0.0, 0.0), Point3::new(1.0, 1.0, 0.0)),
        EdgeFragment::line(Point3::new(1.0, 1.0, 0.0), Point3::new(0.0, 1.0, 0.0)),
    ];
    let err = assemble_loops(&mut topo, &open_edges).unwrap_err();
    assert!(matches!(err, StitchError::OpenLoop { .. }), "got {err:?}");

    // 2. Open shell (5 of 6 faces of a box)
    let mut box_faces = make_split_box_fragments(
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(4.0, 4.0, 4.0),
        1,
        false,
    );
    box_faces.pop();
    let err = stitch_solids(&box_faces).unwrap_err();
    assert!(
        matches!(err, StitchError::DanglingBoundary { use_count: 1, .. }),
        "expected DanglingBoundary(use_count=1), got {err:?}"
    );

    // 3. Non-manifold edge (3 faces meeting at one edge)
    let mut topo3 = Topology::new();
    let s1: SurfaceHandle =
        Arc::new(PlanarSurface::new(Point3::ORIGIN, Vector3::X, Vector3::Y).unwrap());
    let s2: SurfaceHandle =
        Arc::new(PlanarSurface::new(Point3::ORIGIN, Vector3::X, Vector3::Z).unwrap());
    let s3: SurfaceHandle = Arc::new(
        PlanarSurface::new(Point3::ORIGIN, Vector3::X, Vector3::new(0.0, 1.0, 1.0)).unwrap(),
    );
    let f1 = assemble_face(
        &mut topo3,
        &FaceFragment::new(
            s1,
            vec![
                EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)),
                EdgeFragment::line(Point3::new(1.0, 0.0, 0.0), Point3::new(0.5, 1.0, 0.0)),
                EdgeFragment::line(Point3::new(0.5, 1.0, 0.0), Point3::new(0.0, 0.0, 0.0)),
            ],
        ),
    )
    .unwrap();
    let f2 = assemble_face(
        &mut topo3,
        &FaceFragment::new(
            s2,
            vec![
                EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)),
                EdgeFragment::line(Point3::new(1.0, 0.0, 0.0), Point3::new(0.5, 0.0, 1.0)),
                EdgeFragment::line(Point3::new(0.5, 0.0, 1.0), Point3::new(0.0, 0.0, 0.0)),
            ],
        ),
    )
    .unwrap();
    let f3 = assemble_face(
        &mut topo3,
        &FaceFragment::new(
            s3,
            vec![
                EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)),
                EdgeFragment::line(Point3::new(1.0, 0.0, 0.0), Point3::new(0.5, 1.0, 1.0)),
                EdgeFragment::line(Point3::new(0.5, 1.0, 1.0), Point3::new(0.0, 0.0, 0.0)),
            ],
        ),
    )
    .unwrap();
    let err = sew_shells(&mut topo3, &[f1, f2, f3]).unwrap_err();
    assert!(
        matches!(err, StitchError::DanglingBoundary { use_count: 3, .. }),
        "expected DanglingBoundary(use_count=3), got {err:?}"
    );
}

#[test]
fn displaced_g7_pcurve_fails_32_sample_validation() {
    let surf: SurfaceHandle =
        Arc::new(PlanarSurface::new(Point3::ORIGIN, Vector3::X, Vector3::Y).unwrap());
    let mut topo = Topology::new();
    let bad_pcurve = ParameterCurve::line(Point2::new(0.0, 1e-3), Point2::new(1.0, 1e-3));
    let face = assemble_face(
        &mut topo,
        &FaceFragment::new(
            surf,
            vec![
                EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0))
                    .with_pcurve(bad_pcurve),
                EdgeFragment::line(Point3::new(1.0, 0.0, 0.0), Point3::new(1.0, 1.0, 0.0)),
                EdgeFragment::line(Point3::new(1.0, 1.0, 0.0), Point3::new(0.0, 1.0, 0.0)),
                EdgeFragment::line(Point3::new(0.0, 1.0, 0.0), Point3::new(0.0, 0.0, 0.0)),
            ],
        ),
    )
    .unwrap();
    let _ = face;
    let err = validate_pcurves(&topo).expect_err("displaced pcurve must fail T5 check 2");
    assert_eq!(err.code, ValidityCode::PcurveMismatch);
}

#[test]
fn stitcher_tolerance_override_bridges_small_gap() {
    let stitcher = Stitcher::new().with_tolerance(1e-3);
    let mut topo = Topology::new();
    let gap = 5e-4;
    let frags = vec![
        EdgeFragment::line(Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)),
        EdgeFragment::line(Point3::new(1.0, gap, 0.0), Point3::new(1.0, 1.0, 0.0)),
        EdgeFragment::line(Point3::new(1.0, 1.0, 0.0), Point3::new(0.0, 1.0, 0.0)),
        EdgeFragment::line(Point3::new(0.0, 1.0, 0.0), Point3::new(0.0, 0.0, 0.0)),
    ];
    let wires = stitcher
        .assemble_loops(&mut topo, &frags)
        .expect("tolerance override should bridge 0.5 um gap");
    assert_eq!(wires.len(), 1);
    assert_eq!(topo.wire_is_closed(wires[0]), Some(true));
    let _ = Shape::new(wires[0].id(), Orientation::Forward, Transform3::IDENTITY);
}
