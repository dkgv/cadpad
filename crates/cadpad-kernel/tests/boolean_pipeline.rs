use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Instant;

use cadpad_kernel::boolean::{
    BatchPolicy, BooleanOp, BooleanOperand, BooleanResult, BooleanStrategy, boolean_batch_cut,
    boolean_batch_cut_with_policy, boolean_solids, boolean_solids_with_strategy,
};
use cadpad_kernel::curves::Circle;
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, curve_handle, surface_handle};
use cadpad_kernel::math::{Direction3, Point2, Point3, Transform3, Vector3};
use cadpad_kernel::stitching::{EdgeFragment, FaceFragment, Stitcher};
use cadpad_kernel::surfaces::{Cylinder, ParameterCurve, Sphere};
use cadpad_kernel::topology::{Orientation, PlanarSurface, Shape, SurfaceHandle, Topology};
use cadpad_kernel::validity::{ValidityChecker, signed_shell_volume};

/// Every reachable output face has one origin, on the plane of its source face.
fn assert_planar_origins(topo: &Topology, tools: &[Shape], result: &BooleanResult) {
    let on_plane = |topo: &Topology, face| {
        let shape = Shape::new(face, Orientation::Forward, Transform3::IDENTITY);
        let wire = topo.face_outer_wire(shape).unwrap();
        topo.wire_edges(wire)
            .unwrap()
            .iter()
            .flat_map(|&edge| <[Shape; 2]>::from(topo.edge_vertices(edge).unwrap()))
            .map(|vertex| topo.vertex_point(vertex).unwrap())
            .collect::<Vec<_>>()
    };
    let mut faces = result.topology.traverse(result.shape.unwrap()).unwrap().faces;
    let mut named: Vec<_> = result.face_origins.iter().map(|origin| origin.face).collect();
    faces.sort_unstable();
    named.sort_unstable();
    assert_eq!(faces, named);
    for origin in &result.face_origins {
        if let BooleanOperand::B { index } = origin.operand {
            assert!(topo.traverse(tools[index]).unwrap().faces.contains(&origin.source_face));
        }
        let source = on_plane(topo, origin.source_face);
        let output = on_plane(&result.topology, origin.face);
        let shared = |axis: fn(&Point3) -> f64| {
            let value = axis(&source[0]);
            source.iter().chain(&output).all(|point| (axis(point) - value).abs() < 1.0e-6)
        };
        assert!(shared(|p| p.x) || shared(|p| p.y) || shared(|p| p.z), "{origin:?}");
    }
}

#[test]
fn planar_booleans_report_the_origin_of_every_face() {
    let mut topo = Topology::new();
    let plate =
        make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(60.0, 30.0, 10.0));
    let tools: Vec<Shape> = [5.0, 25.0, 45.0]
        .iter()
        .map(|&x| {
            make_box_solid(&mut topo, Point3::new(x, 10.0, 4.0), Point3::new(x + 8.0, 20.0, 15.0))
        })
        .collect();
    for op in [BooleanOp::Cut, BooleanOp::Fuse, BooleanOp::Common] {
        let result = boolean_solids(&topo, plate, tools[0], op).unwrap();
        assert_planar_origins(&topo, &tools[..1], &result);
    }
    for policy in [BatchPolicy::SEQUENTIAL, BatchPolicy { crossover_threshold: 0, ..BatchPolicy::default() }] {
        for op in [BooleanOp::Cut, BooleanOp::Fuse] {
            let result = boolean_batch_cut_with_policy(&topo, plate, &tools, op, policy).unwrap();
            assert_planar_origins(&topo, &tools, &result);
            let used: std::collections::BTreeSet<_> =
                result.face_origins.iter().map(|origin| origin.operand).collect();
            assert_eq!(used.len(), 4, "the target and all three tools");
        }
    }
}

fn make_box_solid(topo: &mut Topology, min: Point3, max: Point3) -> Shape {
    let p000 = Point3::new(min.x, min.y, min.z);
    let p100 = Point3::new(max.x, min.y, min.z);
    let p110 = Point3::new(max.x, max.y, min.z);
    let p010 = Point3::new(min.x, max.y, min.z);
    let p001 = Point3::new(min.x, min.y, max.z);
    let p101 = Point3::new(max.x, min.y, max.z);
    let p111 = Point3::new(max.x, max.y, max.z);
    let p011 = Point3::new(min.x, max.y, max.z);

    let specs: [(Point3, Vector3, Vector3, [Point3; 4]); 6] = [
        // Bottom (-Z)
        (p000, Vector3::X, Vector3::new(0.0, -1.0, 0.0), [p000, p010, p110, p100]),
        // Top (+Z)
        (p001, Vector3::X, Vector3::Y, [p001, p101, p111, p011]),
        // Front (-Y)
        (p000, Vector3::X, Vector3::Z, [p000, p100, p101, p001]),
        // Back (+Y)
        (p010, Vector3::new(-1.0, 0.0, 0.0), Vector3::Z, [p010, p011, p111, p110]),
        // Left (-X)
        (p000, Vector3::new(0.0, -1.0, 0.0), Vector3::Z, [p000, p001, p011, p010]),
        // Right (+X)
        (p100, Vector3::Y, Vector3::Z, [p100, p110, p111, p101]),
    ];

    let mut face_frags = Vec::with_capacity(6);
    for (origin, u_axis, v_axis, corners) in specs {
        let surface: SurfaceHandle =
            Arc::new(PlanarSurface::new(origin, u_axis, v_axis).unwrap());
        let project = |p: Point3| {
            let d = p - origin;
            cadpad_kernel::Point2::new(d.dot(u_axis), d.dot(v_axis))
        };
        let mut edges = Vec::with_capacity(4);
        for i in 0..4 {
            let a = corners[i];
            let b = corners[(i + 1) % 4];
            let pc = ParameterCurve::line(project(a), project(b));
            edges.push(EdgeFragment::line(a, b).with_pcurve(pc));
        }
        face_frags.push(FaceFragment::new(surface, edges));
    }

    let stitcher = Stitcher::new();
    let res = stitcher.stitch_solids(&face_frags).unwrap();
    // Copy into target topology via `copy_transformed`? Instead build directly in `topo`!
    let mut faces = Vec::with_capacity(6);
    for frag in &face_frags {
        faces.push(stitcher.assemble_face(topo, frag).unwrap());
    }
    let shells = stitcher.sew_shells(topo, &faces).unwrap();
    let solids = stitcher.classify_solids(topo, &shells).unwrap();
    assert_eq!(res.solids.len(), 1);
    solids[0]
}

fn result_volume(res: &BooleanResult) -> f64 {
    res.shells
        .iter()
        .map(|&s| signed_shell_volume(&res.topology, s))
        .sum()
}

fn assert_valid_result(res: &BooleanResult) {
    let pcurves = res.topology.validity_pcurves();
    ValidityChecker::with_pcurves(&res.topology, &pcurves)
        .validate()
        .expect("boolean result should pass T5 ValidityChecker");
}

fn assert_close(actual: f64, expected: f64, label: &str) {
    let tol = 1e-4;
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[test]
fn b1_overlapping_boxes_fuse_common_cut_and_inclusion_exclusion() {
    let mut topo = Topology::new();
    let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = make_box_solid(&mut topo, Point3::new(5.0, 5.0, 5.0), Point3::new(15.0, 15.0, 15.0));

    let fuse = boolean_solids(&topo, a, b, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 1);
    assert_close(result_volume(&fuse), 1875.0, "B1 Fuse");

    let common = boolean_solids(&topo, a, b, BooleanOp::Common).unwrap();
    assert_valid_result(&common);
    assert_eq!(common.solids.len(), 1);
    assert_close(result_volume(&common), 125.0, "B1 Common");

    let cut = boolean_solids(&topo, a, b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert_close(result_volume(&cut), 875.0, "B1 Cut");

    assert_close(
        result_volume(&fuse) + result_volume(&common),
        1000.0 + 1000.0,
        "B1 V(A∪B) + V(A∩B) = V(A) + V(B)",
    );
}

#[test]
fn b2_disjoint_boxes() {
    let mut topo = Topology::new();
    let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = make_box_solid(&mut topo, Point3::new(20.0, 0.0, 0.0), Point3::new(30.0, 10.0, 10.0));

    let fuse = boolean_solids(&topo, a, b, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 2);
    assert_close(result_volume(&fuse), 2000.0, "B2 Fuse");

    let common = boolean_solids(&topo, a, b, BooleanOp::Common).unwrap();
    assert!(common.solids.is_empty());
    assert!(common.shape.is_none());
    assert_close(result_volume(&common), 0.0, "B2 Common");

    let cut = boolean_solids(&topo, a, b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert_close(result_volume(&cut), 1000.0, "B2 Cut");

    assert_close(
        result_volume(&fuse) + result_volume(&common),
        2000.0,
        "B2 V(A∪B) + V(A∩B) = V(A) + V(B)",
    );
}

#[test]
fn b3_nested_void_box() {
    let mut topo = Topology::new();
    let outer = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let inner = make_box_solid(&mut topo, Point3::new(2.0, 2.0, 2.0), Point3::new(8.0, 8.0, 8.0));

    let cut = boolean_solids(&topo, outer, inner, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert_eq!(cut.shells.len(), 2);
    assert_close(result_volume(&cut), 784.0, "B3 Cut void");

    let fuse = boolean_solids(&topo, outer, inner, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 1);
    assert_close(result_volume(&fuse), 1000.0, "B3 Fuse");

    let common = boolean_solids(&topo, outer, inner, BooleanOp::Common).unwrap();
    assert_valid_result(&common);
    assert_eq!(common.solids.len(), 1);
    assert_close(result_volume(&common), 216.0, "B3 Common");

    assert_close(
        result_volume(&fuse) + result_volume(&common),
        1000.0 + 216.0,
        "B3 V(A∪B) + V(A∩B) = V(A) + V(B)",
    );
}

#[test]
fn b5_face_contact_boxes() {
    let mut topo = Topology::new();
    let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = make_box_solid(&mut topo, Point3::new(10.0, 0.0, 0.0), Point3::new(20.0, 10.0, 10.0));

    let fuse = boolean_solids(&topo, a, b, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 1);
    assert_close(result_volume(&fuse), 2000.0, "B5 Fuse");

    let common = boolean_solids(&topo, a, b, BooleanOp::Common).unwrap();
    assert!(common.solids.is_empty());
    assert_close(result_volume(&common), 0.0, "B5 Common");

    let cut = boolean_solids(&topo, a, b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert_close(result_volume(&cut), 1000.0, "B5 Cut");

    assert_close(
        result_volume(&fuse) + result_volume(&common),
        2000.0,
        "B5 V(A∪B) + V(A∩B) = V(A) + V(B)",
    );
}

#[test]
fn rigid_motion_sweep_preserves_b1_volumes_and_validity() {
    let axis = Direction3::new(Vector3::new(1.0, 2.0, 3.0)).unwrap();
    let angle = 37.0 * PI / 180.0;
    let rot = Transform3::from_axis_angle(axis, angle);
    let trans = Transform3::from_translation(Vector3::new(1e4, -1e4, 1e4));

    let motions = [
        ("none", Transform3::IDENTITY),
        ("rot_37deg_123", rot),
        ("trans_1e4", trans),
        ("rot_plus_trans", trans.compose(rot)),
    ];

    for (label, xform) in motions {
        let mut topo = Topology::new();
        let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0))
            .transformed(xform);
        let b = make_box_solid(&mut topo, Point3::new(5.0, 5.0, 5.0), Point3::new(15.0, 15.0, 15.0))
            .transformed(xform);

        let fuse = boolean_solids(&topo, a, b, BooleanOp::Fuse).unwrap();
        assert_valid_result(&fuse);
        assert_close(result_volume(&fuse), 1875.0, &format!("{label} Fuse"));

        let common = boolean_solids(&topo, a, b, BooleanOp::Common).unwrap();
        assert_valid_result(&common);
        assert_close(result_volume(&common), 125.0, &format!("{label} Common"));

        let cut = boolean_solids(&topo, a, b, BooleanOp::Cut).unwrap();
        assert_valid_result(&cut);
        assert_close(result_volume(&cut), 875.0, &format!("{label} Cut"));
    }
}

#[test]
fn boolean_batch_cut_sparse_and_dense_batches() {
    // 1. Sparse 4x4 grid of 16 disjoint through-cutters on a 100x100x10 plate.
    let mut topo = Topology::new();
    let plate = make_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(100.0, 100.0, 10.0),
    );
    let mut sparse_tools = Vec::new();
    for ix in 0..4 {
        for iy in 0..4 {
            let x0 = 10.0 + (ix as f64) * 20.0;
            let y0 = 10.0 + (iy as f64) * 20.0;
            sparse_tools.push(make_box_solid(
                &mut topo,
                Point3::new(x0, y0, -5.0),
                Point3::new(x0 + 4.0, y0 + 4.0, 15.0),
            ));
        }
    }
    let expected_sparse_vol = 100_000.0 - 16.0 * (4.0 * 4.0 * 10.0);

    let seq_sparse = boolean_batch_cut_with_policy(
        &topo,
        plate,
        &sparse_tools,
        BooleanOp::Cut,
        BatchPolicy::SEQUENTIAL,
    )
    .unwrap();
    assert_valid_result(&seq_sparse);
    assert_eq!(seq_sparse.solids.len(), 1);
    assert_close(result_volume(&seq_sparse), expected_sparse_vol, "Sparse Cut Seq");

    let batch_sparse = boolean_batch_cut_with_policy(
        &topo,
        plate,
        &sparse_tools,
        BooleanOp::Cut,
        BatchPolicy::BATCHED,
    )
    .unwrap();
    assert_valid_result(&batch_sparse);
    assert_eq!(batch_sparse.solids.len(), 1);
    assert_close(
        result_volume(&batch_sparse),
        expected_sparse_vol,
        "Sparse Cut Batched",
    );

    let default_sparse =
        boolean_batch_cut(&topo, plate, &sparse_tools, BooleanOp::Cut).unwrap();
    assert_valid_result(&default_sparse);
    assert_close(
        result_volume(&default_sparse),
        expected_sparse_vol,
        "Sparse Cut Default",
    );

    // 2. Dense overlapping batch: 6 coplanar-aligned overlapping cutters forming a 35x10x10 slot.
    let mut dense_topo = Topology::new();
    let dense_plate = make_box_solid(
        &mut dense_topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(60.0, 40.0, 10.0),
    );
    let mut dense_tools = Vec::new();
    for i in 0..6 {
        let x0 = 10.0 + (i as f64) * 5.0;
        dense_tools.push(make_box_solid(
            &mut dense_topo,
            Point3::new(x0, 15.0, -5.0),
            Point3::new(x0 + 10.0, 25.0, 15.0),
        ));
    }
    // Union of 6 overlapping 10x10 boxes shifted by 5 in X is [10, 45] x [15, 25] = 35 x 10 = 350 area.
    let expected_dense_cut_vol = 60.0 * 40.0 * 10.0 - 35.0 * 10.0 * 10.0;

    let batch_dense = boolean_batch_cut_with_policy(
        &dense_topo,
        dense_plate,
        &dense_tools,
        BooleanOp::Cut,
        BatchPolicy::BATCHED,
    )
    .unwrap();
    assert_valid_result(&batch_dense);
    assert_close(
        result_volume(&batch_dense),
        expected_dense_cut_vol,
        "Dense Cut Batched",
    );

    // Dense Common: intersection of plate with union of cutters = 35 * 10 * 10 = 3500.
    let batch_common = boolean_batch_cut_with_policy(
        &dense_topo,
        dense_plate,
        &dense_tools,
        BooleanOp::Common,
        BatchPolicy::BATCHED,
    )
    .unwrap();
    assert_valid_result(&batch_common);
    assert_close(result_volume(&batch_common), 3500.0, "Dense Common Batched");

    // Dense Fuse: union of plate [0,60]x[0,40]x[0,10] with 6 overlapping cutters
    // [10,45]x[15,25]x[-5,15] = 24000 + 35*10*10 = 27500.
    let batch_fuse = boolean_batch_cut_with_policy(
        &dense_topo,
        dense_plate,
        &dense_tools,
        BooleanOp::Fuse,
        BatchPolicy::BATCHED,
    )
    .unwrap();
    assert_valid_result(&batch_fuse);
    assert_close(result_volume(&batch_fuse), 27500.0, "Dense Fuse Batched");
}

#[test]
fn boolean_strategies_agree_on_b1_b3_b5_and_multi_cut_plate() {
    let strategies = [
        ("Global", BooleanStrategy::Global),
        ("LocalClassification", BooleanStrategy::LocalClassification),
        ("MeshSeeded", BooleanStrategy::MeshSeeded),
    ];

    // B1: overlapping boxes
    {
        let mut topo = Topology::new();
        let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
        let b = make_box_solid(&mut topo, Point3::new(5.0, 5.0, 5.0), Point3::new(15.0, 15.0, 15.0));
        for (name, strat) in strategies {
            for (op, expected) in [
                (BooleanOp::Fuse, 1875.0),
                (BooleanOp::Cut, 875.0),
                (BooleanOp::Common, 125.0),
            ] {
                let res = boolean_solids_with_strategy(&topo, a, b, op, strat).unwrap();
                assert_valid_result(&res);
                assert_close(result_volume(&res), expected, &format!("B1 {name} {}", op.name()));
            }
        }
    }

    // B3: nested void box
    {
        let mut topo = Topology::new();
        let outer = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
        let inner = make_box_solid(&mut topo, Point3::new(2.0, 2.0, 2.0), Point3::new(8.0, 8.0, 8.0));
        for (name, strat) in strategies {
            for (op, expected) in [
                (BooleanOp::Cut, 784.0),
                (BooleanOp::Fuse, 1000.0),
                (BooleanOp::Common, 216.0),
            ] {
                let res = boolean_solids_with_strategy(&topo, outer, inner, op, strat).unwrap();
                assert_valid_result(&res);
                assert_close(result_volume(&res), expected, &format!("B3 {name} {}", op.name()));
            }
        }
    }

    // B5: face-contact boxes
    {
        let mut topo = Topology::new();
        let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
        let b = make_box_solid(&mut topo, Point3::new(10.0, 0.0, 0.0), Point3::new(20.0, 10.0, 10.0));
        for (name, strat) in strategies {
            for (op, expected) in [
                (BooleanOp::Fuse, 2000.0),
                (BooleanOp::Cut, 1000.0),
                (BooleanOp::Common, 0.0),
            ] {
                let res = boolean_solids_with_strategy(&topo, a, b, op, strat).unwrap();
                if expected > 0.0 {
                    assert_valid_result(&res);
                }
                assert_close(result_volume(&res), expected, &format!("B5 {name} {}", op.name()));
            }
        }
    }

    // Multi-cut plate: 40x40x10 plate with 2 sequential through-cuts (4x4 each) + 1 pocket cut
    {
        let mut topo = Topology::new();
        let plate = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(40.0, 40.0, 10.0));
        let h1 = make_box_solid(&mut topo, Point3::new(5.0, 5.0, -5.0), Point3::new(9.0, 9.0, 15.0));
        let h2 = make_box_solid(&mut topo, Point3::new(25.0, 25.0, -5.0), Point3::new(29.0, 29.0, 15.0));
        let base = boolean_batch_cut(&topo, plate, &[h1, h2], BooleanOp::Cut).unwrap();
        let base_shape = base.shape.unwrap();
        let mut t2 = base.topology;
        let pocket = make_box_solid(&mut t2, Point3::new(12.0, 12.0, 5.0), Point3::new(22.0, 22.0, 15.0));
        let expected_vol = 16_000.0 - 2.0 * 160.0 - 500.0;

        for (name, strat) in strategies {
            let res = boolean_solids_with_strategy(&t2, base_shape, pocket, BooleanOp::Cut, strat)
                .unwrap();
            assert_valid_result(&res);
            assert_close(result_volume(&res), expected_vol, &format!("MultiCutPlate {name}"));
        }
    }
}

fn make_sphere_solid(topo: &mut Topology, center: Point3, radius: f64) -> Shape {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let south = topo.add_vertex(Point3::new(center.x, center.y, center.z - radius));
    let north = topo.add_vertex(Point3::new(center.x, center.y, center.z + radius));
    let meridian = Circle::with_x_axis(
        center,
        Direction3::new(Vector3::new(0.0, -1.0, 0.0)).unwrap(),
        Direction3::X,
        radius,
    )
    .unwrap();
    let arc = meridian.arc(-FRAC_PI_2, PI);
    let seam = topo
        .add_edge(
            curve_handle(CurveGeom::Arc(arc)),
            (-FRAC_PI_2, FRAC_PI_2),
            south,
            north,
        )
        .unwrap();
    let wire = topo.add_wire(&[seam, seam.reversed()]).unwrap();
    let sphere = Sphere::with_x_axis(center, Direction3::Z, Direction3::X, radius).unwrap();
    let face = topo
        .add_face(Some(surface_handle(SurfaceGeom::Sphere(sphere))), wire, &[])
        .unwrap();
    topo.attach_oriented_pcurve(
        face.id(),
        seam.id(),
        Orientation::Forward,
        ParameterCurve::line(Point2::new(TAU, -FRAC_PI_2), Point2::new(TAU, FRAC_PI_2)),
    )
    .unwrap();
    topo.attach_oriented_pcurve(
        face.id(),
        seam.id(),
        Orientation::Reversed,
        ParameterCurve::line(Point2::new(0.0, -FRAC_PI_2), Point2::new(0.0, FRAC_PI_2)),
    )
    .unwrap();
    let shell = topo.add_shell(&[face]).unwrap();
    topo.add_solid(&[shell]).unwrap()
}

fn make_cylinder_solid(
    topo: &mut Topology,
    origin: Point3,
    axis: Direction3,
    radius: f64,
    height: f64,
) -> Shape {
    use std::f64::consts::TAU;
    let x_vec = if axis.as_vector().dot(Vector3::X).abs() < 0.9 {
        Vector3::X
    } else {
        Vector3::Y
    };
    let x_dir = Direction3::new(
        (x_vec - axis.as_vector() * x_vec.dot(axis.as_vector()))
            .normalize()
            .unwrap()
            .as_vector(),
    )
    .unwrap();
    let top_origin = origin + axis.as_vector() * height;
    let vb = topo.add_vertex(origin + x_dir.as_vector() * radius);
    let vt = topo.add_vertex(top_origin + x_dir.as_vector() * radius);

    let bot_circle = Circle::with_x_axis(origin, axis, x_dir, radius).unwrap();
    let top_circle = Circle::with_x_axis(top_origin, axis, x_dir, radius).unwrap();
    let bottom = topo
        .add_edge(curve_handle(CurveGeom::Circle(bot_circle)), (0.0, TAU), vb, vb)
        .unwrap();
    let top = topo
        .add_edge(curve_handle(CurveGeom::Circle(top_circle)), (0.0, TAU), vt, vt)
        .unwrap();
    let seam = topo.add_line_edge(vb, vt).unwrap();

    let wall_surf = Cylinder::with_x_axis(origin, axis, x_dir, radius).unwrap();
    let wall_wire = topo
        .add_wire(&[bottom, seam, top.reversed(), seam.reversed()])
        .unwrap();
    let wall = topo
        .add_face(
            Some(surface_handle(SurfaceGeom::Cylinder(wall_surf))),
            wall_wire,
            &[],
        )
        .unwrap();
    topo.attach_pcurve(
        wall.id(),
        bottom.id(),
        ParameterCurve::line(Point2::new(0.0, 0.0), Point2::new(TAU, 0.0)),
    )
    .unwrap();
    topo.attach_pcurve(
        wall.id(),
        top.id(),
        ParameterCurve::line(Point2::new(0.0, height), Point2::new(TAU, height)),
    )
    .unwrap();
    topo.attach_oriented_pcurve(
        wall.id(),
        seam.id(),
        Orientation::Forward,
        ParameterCurve::line(Point2::new(TAU, 0.0), Point2::new(TAU, height)),
    )
    .unwrap();
    topo.attach_oriented_pcurve(
        wall.id(),
        seam.id(),
        Orientation::Reversed,
        ParameterCurve::line(Point2::new(0.0, 0.0), Point2::new(0.0, height)),
    )
    .unwrap();

    let neg_axis = -axis;
    let bot_plane = PlanarSurface::new(origin, x_dir.as_vector(), neg_axis.cross(x_dir)).unwrap();
    let bot_wire = topo.add_wire(&[bottom.reversed()]).unwrap();
    let bot_face = topo.add_face(Some(Arc::new(bot_plane)), bot_wire, &[]).unwrap();

    let top_plane = PlanarSurface::new(top_origin, x_dir.as_vector(), axis.cross(x_dir)).unwrap();
    let top_wire = topo.add_wire(&[top]).unwrap();
    let top_face = topo.add_face(Some(Arc::new(top_plane)), top_wire, &[]).unwrap();

    let shell = topo.add_shell(&[wall, bot_face, top_face]).unwrap();
    topo.add_solid(&[shell]).unwrap()
}

#[test]
#[ignore = "WIP: sphere pole-crossing intersection needs pcurve split at poles"]
fn curved_box_sphere_common_cut_and_fuse() {
    let mut topo = Topology::new();
    let box_a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let sphere_b = make_sphere_solid(&mut topo, Point3::new(10.0, 5.0, 5.0), 4.0);

    let v_box = 1000.0;
    let v_sphere = 4.0 / 3.0 * PI * 64.0;
    let v_half = 0.5 * v_sphere;

    let common = boolean_solids(&topo, box_a, sphere_b, BooleanOp::Common).unwrap();
    assert_valid_result(&common);
    assert_eq!(common.solids.len(), 1);
    assert!((result_volume(&common) - v_half).abs() < 1.0e-2);

    let cut = boolean_solids(&topo, box_a, sphere_b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert!((result_volume(&cut) - (v_box - v_half)).abs() < 1.0e-2);

    let fuse = boolean_solids(&topo, box_a, sphere_b, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 1);
    assert!((result_volume(&fuse) - (v_box + v_half)).abs() < 1.0e-2);
}

#[test]
fn curved_box_minus_cylinder_through_hole() {
    let mut topo = Topology::new();
    let box_a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let cyl_b = make_cylinder_solid(
        &mut topo,
        Point3::new(5.0, 5.0, -2.0),
        Direction3::Z,
        2.0,
        14.0,
    );

    let v_box = 1000.0;
    let v_hole = PI * 4.0 * 10.0;

    let cut = boolean_solids(&topo, box_a, cyl_b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);
    assert!((result_volume(&cut) - (v_box - v_hole)).abs() < 1.0e-2);

    let common = boolean_solids(&topo, box_a, cyl_b, BooleanOp::Common).unwrap();
    assert_valid_result(&common);
    assert_eq!(common.solids.len(), 1);
    assert!((result_volume(&common) - v_hole).abs() < 1.0e-2);
}

#[test]
#[ignore = "WIP: cylinder-cylinder general intersection edges not yet shared in Stitcher"]
fn curved_cylinder_cylinder_fuse_common_and_cut() {
    let mut topo = Topology::new();
    let cyl_a = make_cylinder_solid(
        &mut topo,
        Point3::new(0.0, 0.0, -5.0),
        Direction3::Z,
        3.0,
        10.0,
    );
    let cyl_b = make_cylinder_solid(
        &mut topo,
        Point3::new(-5.0, 0.0, 0.0),
        Direction3::X,
        2.0,
        10.0,
    );

    let v_a = PI * 9.0 * 10.0;
    let v_b = PI * 4.0 * 10.0;

    let fuse = boolean_solids(&topo, cyl_a, cyl_b, BooleanOp::Fuse).unwrap();
    assert_valid_result(&fuse);
    assert_eq!(fuse.solids.len(), 1);

    let common = boolean_solids(&topo, cyl_a, cyl_b, BooleanOp::Common).unwrap();
    assert_valid_result(&common);
    assert_eq!(common.solids.len(), 1);

    let cut = boolean_solids(&topo, cyl_a, cyl_b, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    assert_eq!(cut.solids.len(), 1);

    assert!(
        (result_volume(&fuse) + result_volume(&common) - (v_a + v_b)).abs() < 1.0e-2,
        "V(A∪B) + V(A∩B) = V(A) + V(B)"
    );
    assert!(
        (result_volume(&cut) + result_volume(&common) - v_a).abs() < 1.0e-2,
        "V(A\\B) + V(A∩B) = V(A)"
    );
}

#[test]
fn p6_and_p10_benchmark_report() {
    let counts = [1usize, 2, 3, 4, 8, 16];
    for &n in &counts {
        let mut topo = Topology::new();
        let plate = make_box_solid(
            &mut topo,
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(200.0, 200.0, 10.0),
        );
        let mut tools = Vec::with_capacity(n);
        for i in 0..n {
            let ix = i % 4;
            let iy = i / 4;
            let x0 = 10.0 + (ix as f64) * 40.0;
            let y0 = 10.0 + (iy as f64) * 40.0;
            tools.push(make_box_solid(
                &mut topo,
                Point3::new(x0, y0, -5.0),
                Point3::new(x0 + 8.0, y0 + 8.0, 15.0),
            ));
        }

        let t0 = Instant::now();
        let seq = boolean_batch_cut_with_policy(
            &topo,
            plate,
            &tools,
            BooleanOp::Cut,
            BatchPolicy::SEQUENTIAL,
        )
        .unwrap();
        let seq_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let bat = boolean_batch_cut_with_policy(
            &topo,
            plate,
            &tools,
            BooleanOp::Cut,
            BatchPolicy::BATCHED,
        )
        .unwrap();
        let bat_ms = t1.elapsed().as_secs_f64() * 1000.0;

        assert_close(result_volume(&seq), result_volume(&bat), &format!("P6 n={n}"));
        println!("P6_BENCH,n={n},seq_ms={seq_ms:.3},batched_ms={bat_ms:.3}");
    }

    // P10 / P11 strategy comparison across B1, B3, B5, and MultiCutPlate.
    let mut topo_b1 = Topology::new();
    let b1_a = make_box_solid(&mut topo_b1, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b1_b = make_box_solid(&mut topo_b1, Point3::new(5.0, 5.0, 5.0), Point3::new(15.0, 15.0, 15.0));

    let mut topo_b3 = Topology::new();
    let b3_a = make_box_solid(&mut topo_b3, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b3_b = make_box_solid(&mut topo_b3, Point3::new(2.0, 2.0, 2.0), Point3::new(8.0, 8.0, 8.0));

    let mut topo_b5 = Topology::new();
    let b5_a = make_box_solid(&mut topo_b5, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b5_b = make_box_solid(&mut topo_b5, Point3::new(10.0, 0.0, 0.0), Point3::new(20.0, 10.0, 10.0));

    let cases = [
        ("B1_cut", &topo_b1, b1_a, b1_b, BooleanOp::Cut),
        ("B1_fuse", &topo_b1, b1_a, b1_b, BooleanOp::Fuse),
        ("B3_cut", &topo_b3, b3_a, b3_b, BooleanOp::Cut),
        ("B5_fuse", &topo_b5, b5_a, b5_b, BooleanOp::Fuse),
    ];

    for (label, topo, sa, sb, op) in cases {
        for (sname, strat) in [
            ("Global", BooleanStrategy::Global),
            ("LocalClassification", BooleanStrategy::LocalClassification),
            ("MeshSeeded", BooleanStrategy::MeshSeeded),
        ] {
            let t0 = Instant::now();
            let res = boolean_solids_with_strategy(topo, sa, sb, op, strat).unwrap();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "P10_BENCH,case={label},strategy={sname},ms={ms:.3},vol={:.3}",
                result_volume(&res)
            );
        }
    }
}

#[test]
fn compound_cut_distributes_over_components_and_keeps_valid_closed_solids() {
    let mut topo = Topology::new();
    let left = make_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
    );
    let right = make_box_solid(
        &mut topo,
        Point3::new(10.0, 0.0, 0.0),
        Point3::new(20.0, 10.0, 10.0),
    );
    let compound = topo.add_compound(&[left, right]).unwrap();
    let tool = make_box_solid(
        &mut topo,
        Point3::new(7.0, 3.0, -5.0),
        Point3::new(12.0, 7.0, 15.0),
    );
    let result = boolean_solids(&topo, compound, tool, BooleanOp::Cut).unwrap();
    assert_eq!(result.solids.len(), 2);
    assert_close(result_volume(&result), 1800.0, "compound cut volume");
}

#[test]
fn disjoint_cut_passthrough_copies_only_the_operand_subshape() {
    let mut topo = Topology::new();
    let kept = make_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
    );
    let far = make_box_solid(
        &mut topo,
        Point3::new(30.0, 0.0, 0.0),
        Point3::new(40.0, 10.0, 10.0),
    );
    let result = boolean_solids(&topo, kept, far, BooleanOp::Cut).unwrap();
    assert_valid_result(&result);
    assert_eq!(result.solids.len(), 1);
    assert_close(result_volume(&result), 1000.0, "disjoint cut volume");
}

#[test]
fn curved_box_with_two_parallel_cylinder_holes_stays_valid() {
    let mut topo = Topology::new();
    let plate = make_box_solid(
        &mut topo,
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 10.0),
    );
    let first = make_cylinder_solid(
        &mut topo,
        Point3::new(3.0, -2.0, 5.0),
        Direction3::Y,
        1.0,
        14.0,
    );
    let second = make_cylinder_solid(
        &mut topo,
        Point3::new(7.0, -2.0, 5.0),
        Direction3::Y,
        1.0,
        14.0,
    );
    let cut_one = boolean_solids(&topo, plate, first, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut_one);
    let mut merged = cut_one.topology.clone();
    let root = cut_one.shape.unwrap();
    let second = merged.append(&topo, second);
    let cut_two = boolean_solids(&merged, root, second, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut_two);
    assert_eq!(cut_two.solids.len(), 1);
    assert_close(
        result_volume(&cut_two),
        1000.0 - 2.0 * PI * 1.0 * 1.0 * 10.0,
        "two parallel cylinder holes volume",
    );
}

// ---------------------------------------------------------------------------
// Near-coincident inputs from 6-decimal-rounded coordinates
// ---------------------------------------------------------------------------

/// Builds a closed convex polyhedron from planar corner lists (any winding;
/// each face is oriented away from the vertex centroid).
fn make_polyhedron_solid(topo: &mut Topology, faces: &[Vec<Point3>]) -> Shape {
    let mut sum = Vector3::new(0.0, 0.0, 0.0);
    let mut count = 0.0;
    for face in faces {
        for p in face {
            sum = sum + Vector3::new(p.x, p.y, p.z);
            count += 1.0;
        }
    }
    let centroid = Vector3::new(sum.x / count, sum.y / count, sum.z / count);

    let stitcher = Stitcher::new();
    let mut face_frags = Vec::with_capacity(faces.len());
    for face in faces {
        let mut corners = face.clone();
        let len = corners.len();
        let newell = |c: &[Point3]| {
            let (mut nx, mut ny, mut nz) = (0.0, 0.0, 0.0);
            for i in 0..len {
                let a = c[i];
                let b = c[(i + 1) % len];
                nx += (a.y - b.y) * (a.z + b.z);
                ny += (a.z - b.z) * (a.x + b.x);
                nz += (a.x - b.x) * (a.y + b.y);
            }
            Vector3::new(nx, ny, nz)
        };
        let mut n = newell(&corners);
        let mid = corners.iter().fold(Vector3::new(0.0, 0.0, 0.0), |acc, p| {
            acc + Vector3::new(p.x / len as f64, p.y / len as f64, p.z / len as f64)
        });
        if n.dot(mid - centroid) < 0.0 {
            corners.reverse();
            n = newell(&corners);
        }
        let n = n.normalize().unwrap().as_vector();
        let origin = corners[0];
        let u_axis = (corners[1] - corners[0]).normalize().unwrap().as_vector();
        let v_axis = n.cross(u_axis);
        let surface: SurfaceHandle =
            Arc::new(PlanarSurface::new(origin, u_axis, v_axis).unwrap());
        let project = |p: Point3| {
            let d = p - origin;
            cadpad_kernel::Point2::new(d.dot(u_axis), d.dot(v_axis))
        };
        let mut edges = Vec::with_capacity(len);
        for i in 0..len {
            let a = corners[i];
            let b = corners[(i + 1) % len];
            let pc = ParameterCurve::line(project(a), project(b));
            edges.push(EdgeFragment::line(a, b).with_pcurve(pc));
        }
        face_frags.push(FaceFragment::new(surface, edges));
    }

    let mut assembled = Vec::with_capacity(face_frags.len());
    for frag in &face_frags {
        assembled.push(stitcher.assemble_face(topo, frag).unwrap());
    }
    let shells = stitcher.sew_shells(topo, &assembled).unwrap();
    let solids = stitcher.classify_solids(topo, &shells).unwrap();
    assert_eq!(solids.len(), 1);
    solids[0]
}

/// Convex prism: `ring` is the base polygon, `extrude` the sweep vector.
fn make_prism_solid(topo: &mut Topology, ring: &[Point3], extrude: Vector3) -> Shape {
    let top: Vec<Point3> = ring.iter().map(|&p| p + extrude).collect();
    let n = ring.len();
    let mut faces = vec![ring.to_vec(), top.clone()];
    for i in 0..n {
        let j = (i + 1) % n;
        faces.push(vec![ring[i], ring[j], top[j], top[i]]);
    }
    make_polyhedron_solid(topo, &faces)
}

/// Hexahedron from 8 corners ordered p000, p100, p110, p010, p001, p101, p111, p011.
fn make_hexahedron_solid(topo: &mut Topology, c: [Point3; 8]) -> Shape {
    let idx: [[usize; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [3, 7, 6, 2],
        [0, 4, 7, 3],
        [1, 2, 6, 5],
    ];
    let faces: Vec<Vec<Point3>> = idx.iter().map(|f| f.iter().map(|&i| c[i]).collect()).collect();
    make_polyhedron_solid(topo, &faces)
}

fn xy_prism(topo: &mut Topology, profile: &[(f64, f64)], z0: f64, height: f64) -> Shape {
    let ring: Vec<Point3> = profile.iter().map(|&(x, y)| Point3::new(x, y, z0)).collect();
    make_prism_solid(topo, &ring, Vector3::new(0.0, 0.0, height))
}

fn face_count(res: &BooleanResult) -> usize {
    res.shells
        .iter()
        .map(|&s| res.topology.shell_faces(s).map_or(0, |f| f.len()))
        .sum()
}

/// Continue a boolean chain on the previous result.
fn chain_cut(prev: &BooleanResult, tool_topo: &Topology, tool: Shape) -> BooleanResult {
    let mut merged = prev.topology.clone();
    let root = prev.shape.expect("previous result must be non-empty");
    let tool = merged.append(tool_topo, tool);
    boolean_solids(&merged, root, tool, BooleanOp::Cut).expect("chained cut should succeed")
}

const TAPER_NEG: [(f64, f64); 4] = [(45.0, -16.0), (45.0, -60.0), (222.0, -60.0), (222.0, -24.045455)];
const TAPER_POS: [(f64, f64); 4] = [(45.0, 16.0), (222.0, 24.045455), (222.0, 60.0), (45.0, 60.0)];

#[test]
fn near_coplanar_taper_cuts_then_hex_cut_stays_valid() {
    let mut topo = Topology::new();
    let base = xy_prism(
        &mut topo,
        &[(15.0, -14.636364), (221.0, -24.0), (221.0, 24.0), (15.0, 14.636364)],
        0.0,
        16.0,
    );
    let taper_neg = xy_prism(&mut topo, &TAPER_NEG, -5.0, 70.0);
    let taper_pos = xy_prism(&mut topo, &TAPER_POS, -5.0, 70.0);
    // Hexagon in (y, z) centered (-9, 16), circumradius 7.852, extruded along +x.
    let hex_ring: Vec<Point3> = [
        (-1.148, 16.0),
        (-5.074, 22.8),
        (-12.926, 22.8),
        (-16.852, 16.0),
        (-12.926, 9.2),
        (-5.074, 9.2),
    ]
    .iter()
    .map(|&(y, z)| Point3::new(198.4, y, z))
    .collect();
    let hex = make_prism_solid(&mut topo, &hex_ring, Vector3::new(13.6, 0.0, 0.0));

    // The tapers' slanted faces coincide with the base side faces to ~5e-7 mm,
    // so they remove nothing of the base.
    let base_area = 0.5 * (29.272728 + 48.0) * 206.0;
    let base_volume = base_area * 16.0;
    let cut1 = boolean_solids(&topo, base, taper_neg, BooleanOp::Cut).unwrap();
    assert_valid_at_boolean_tolerance(&cut1);
    assert_eq!(cut1.solids.len(), 1);
    assert_close_loose(result_volume(&cut1), base_volume, 0.05, "base minus negative taper");
    let cut2 = chain_cut(&cut1, &topo, taper_pos);
    assert_valid_at_boolean_tolerance(&cut2);
    assert_eq!(cut2.solids.len(), 1);
    assert_close_loose(result_volume(&cut2), base_volume, 0.05, "base minus both tapers");

    let cut3 = chain_cut(&cut2, &topo, hex);
    assert_valid_at_boolean_tolerance(&cut3);
    assert_eq!(cut3.solids.len(), 1);
    let r: f64 = 7.852;
    let hex_area = 1.5 * 3.0_f64.sqrt() * r * r;
    // Only the half of the hexagon below z = 16 lies inside the 16 mm plate.
    let expected = base_volume - 13.6 * 0.5 * hex_area;
    assert_close_loose(result_volume(&cut3), expected, 0.05, "base minus tapers and hex");
}

/// Inputs rounded to 6 decimals are only coincident to ~5e-7 mm, so results
/// are checked at the boolean's own linear tolerance (16 x confusion), the
/// same tolerance the pipeline validates its output with.
fn assert_valid_at_boolean_tolerance(res: &BooleanResult) {
    let pcurves = res.topology.validity_pcurves();
    ValidityChecker::with_pcurves(&res.topology, &pcurves)
        .with_tolerance(1.6e-6)
        .validate()
        .expect("boolean result should be valid at the boolean tolerance");
}

fn assert_close_loose(actual: f64, expected: f64, tol: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[test]
fn grazing_taper_cuts_leave_no_sliver_faces_and_allow_curved_cut() {
    let mut topo = Topology::new();
    let flange = make_box_solid(
        &mut topo,
        Point3::new(212.0, -24.0, 0.0),
        Point3::new(221.0, 24.0, 60.0),
    );
    let taper_neg = xy_prism(&mut topo, &TAPER_NEG, -5.0, 70.0);
    let taper_pos = xy_prism(&mut topo, &TAPER_POS, -5.0, 70.0);
    let hole = make_cylinder_solid(
        &mut topo,
        Point3::new(196.5, -9.0, 16.0),
        Direction3::X,
        4.25,
        25.5,
    );

    // Each taper shaves a wedge that is 0.409 mm thick at x = 212 and vanishes
    // at x = 221 (where it passes within ~5e-7 mm of the box edge).
    let slope = (24.045455 - 16.0) / 177.0;
    let thickness = 24.0 - (16.0 + slope * (212.0 - 45.0));
    let wedge = 0.5 * 9.0 * thickness * 60.0;
    let tapered_volume = 9.0 * 48.0 * 60.0 - 2.0 * wedge;

    let cut1 = boolean_solids(&topo, flange, taper_neg, BooleanOp::Cut).unwrap();
    assert_valid_at_boolean_tolerance(&cut1);
    assert_close_loose(result_volume(&cut1), 9.0 * 48.0 * 60.0 - wedge, 1e-3, "flange minus one taper");
    let common = boolean_solids(&topo, flange, taper_neg, BooleanOp::Common).unwrap();
    assert_close_loose(result_volume(&common), wedge, 1e-3, "taper wedge");
    let cut2 = chain_cut(&cut1, &topo, taper_pos);
    assert_valid_at_boolean_tolerance(&cut2);
    assert_close_loose(result_volume(&cut2), tapered_volume, 0.05, "flange minus tapers");
    // x = 212, x = 221, z = 0, z = 60 and the two slanted faces; a sliver
    // from an off-edge intersection line would add faces.
    assert_eq!(face_count(&cut2), 6, "no sliver faces after grazing cuts");

    let cut3 = chain_cut(&cut2, &topo, hole);
    assert_valid_at_boolean_tolerance(&cut3);
    assert_eq!(cut3.solids.len(), 1);
    assert_close_loose(
        result_volume(&cut3),
        tapered_volume - PI * 4.25 * 4.25 * 9.0,
        0.05,
        "flange minus tapers and bolt hole",
    );
}

fn corner_notch_tool(topo: &mut Topology, top_tilt_rad: f64) -> Shape {
    // Block x 5..15, y 5..15, z 5..10 whose top face is tilted about the x = 5 edge.
    let dz = top_tilt_rad * 10.0;
    make_hexahedron_solid(
        topo,
        [
            Point3::new(5.0, 5.0, 5.0),
            Point3::new(15.0, 5.0, 5.0),
            Point3::new(15.0, 15.0, 5.0),
            Point3::new(5.0, 15.0, 5.0),
            Point3::new(5.0, 5.0, 10.0),
            Point3::new(15.0, 5.0, 10.0 + dz),
            Point3::new(15.0, 15.0, 10.0 + dz),
            Point3::new(5.0, 15.0, 10.0),
        ],
    )
}

#[test]
fn near_coplanar_tilted_cut_matches_exactly_coplanar_cut() {
    let mut exact_topo = Topology::new();
    let a = make_box_solid(&mut exact_topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = corner_notch_tool(&mut exact_topo, 0.0);
    let exact = boolean_solids(&exact_topo, a, b, BooleanOp::Cut).unwrap();
    assert_valid_result(&exact);

    let mut tilted_topo = Topology::new();
    let a = make_box_solid(&mut tilted_topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = corner_notch_tool(&mut tilted_topo, 1e-9);
    let tilted = boolean_solids(&tilted_topo, a, b, BooleanOp::Cut).unwrap();
    assert_valid_result(&tilted);

    assert_close_loose(result_volume(&exact), 875.0, 1e-6, "exact notch volume");
    assert_close_loose(result_volume(&tilted), 875.0, 1e-4, "tilted notch volume");
    assert_eq!(face_count(&tilted), face_count(&exact));
}

#[test]
fn genuinely_shallow_wedge_cut_still_removes_the_wedge() {
    let mut topo = Topology::new();
    let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    // Tool bottom plane z = 9.995 + 0.001 x crosses the top face z = 10 at x = 5
    // at an angle of 1e-3 rad; the removed wedge is 5e-3 mm thick at x = 0.
    let bottom = |x: f64| 9.995 + 0.001 * x;
    let tool = make_hexahedron_solid(
        &mut topo,
        [
            Point3::new(-5.0, -5.0, bottom(-5.0)),
            Point3::new(15.0, -5.0, bottom(15.0)),
            Point3::new(15.0, 15.0, bottom(15.0)),
            Point3::new(-5.0, 15.0, bottom(-5.0)),
            Point3::new(-5.0, -5.0, 20.0),
            Point3::new(15.0, -5.0, 20.0),
            Point3::new(15.0, 15.0, 20.0),
            Point3::new(-5.0, 15.0, 20.0),
        ],
    );
    let cut = boolean_solids(&topo, a, tool, BooleanOp::Cut).unwrap();
    assert_valid_result(&cut);
    let wedge = 0.5 * 5.0 * 0.005 * 10.0;
    assert_close_loose(result_volume(&cut), 1000.0 - wedge, 1e-4, "shallow wedge removed");
}

/// A tool that only touches a bored block face-to-face (its face is coplanar
/// with the face carrying the bore's rim, and its edge crosses the rim) must
/// leave the block unchanged. The contact circle retraces the cylinder rim,
/// which the edge-face roots split differently from the contact imprint.
#[test]
fn face_touching_cut_across_a_bore_rim_is_a_no_op() {
    for (y_max, overlap) in [(-9.0, 0.0), (-9.5, 0.0), (-9.0, 1.0), (-9.5, 1.0)] {
        let mut topo = Topology::new();
        let block = make_box_solid(&mut topo, Point3::new(212.0, -24.0, 0.0), Point3::new(221.0, 24.0, 60.0));
        let bore = make_cylinder_solid(&mut topo, Point3::new(196.5, -9.0, 16.0), Direction3::X, 4.25, 25.5);
        let slot = make_box_solid(
            &mut topo,
            Point3::new(198.4, -25.0, 9.2),
            Point3::new(212.0 + overlap, y_max, 22.8),
        );
        let bored = boolean_solids(&topo, block, bore, BooleanOp::Cut).unwrap();
        let bored_volume = 9.0 * 48.0 * 60.0 - PI * 4.25 * 4.25 * 9.0;
        assert_close_loose(result_volume(&bored), bored_volume, 1e-6, "bored block");
        let slotted = chain_cut(&bored, &topo, slot);
        assert_valid_at_boolean_tolerance(&slotted);
        assert_eq!(slotted.solids.len(), 1);
        if overlap == 0.0 {
            assert_close_loose(result_volume(&slotted), bored_volume, 1e-6, "touching slot");
        } else {
            assert!(result_volume(&slotted) < bored_volume - 1.0, "overlapping slot removes material");
        }
    }
}

/// Two unit-half-size boxes overlapping by 0.5 along x, the second rotated by
/// a tiny angle. Below tolerance their side faces are coplanar within the
/// faces' extents; well above it they intersect cleanly. Both regimes must
/// satisfy inclusion-exclusion. (Tilts that put the faces just over the
/// boolean tolerance apart, ~3-30x the first case here, are a known gap.)
#[test]
fn nearly_parallel_overlapping_boxes_keep_inclusion_exclusion() {
    for scale in [0.1, 1.0, 100.0] {
        let (ax, ay) = (scale * 0.00001_f64.to_radians(), scale * 0.00002_f64.to_radians());
        let place = |p: Point3| {
            let (y1, z1) = (p.y * ax.cos() - p.z * ax.sin(), p.y * ax.sin() + p.z * ax.cos());
            let (x2, z2) = (p.x * ay.cos() + z1 * ay.sin(), -p.x * ay.sin() + z1 * ay.cos());
            Point3::new(x2 + 1.5, y1, z2)
        };
        let corners = [
            (-1.0, -1.0, -1.0),
            (1.0, -1.0, -1.0),
            (1.0, 1.0, -1.0),
            (-1.0, 1.0, -1.0),
            (-1.0, -1.0, 1.0),
            (1.0, -1.0, 1.0),
            (1.0, 1.0, 1.0),
            (-1.0, 1.0, 1.0),
        ]
        .map(|(x, y, z)| place(Point3::new(x, y, z)));
        let run = |op| {
            let mut topo = Topology::new();
            let a = make_box_solid(&mut topo, Point3::new(-1.0, -1.0, -1.0), Point3::new(1.0, 1.0, 1.0));
            let b = make_hexahedron_solid(&mut topo, corners);
            let res = boolean_solids(&topo, a, b, op)
                .unwrap_or_else(|e| panic!("{op:?} at tilt scale {scale}: {e:?}"));
            assert_eq!(res.solids.len(), 1, "{op:?} at tilt scale {scale}");
            result_volume(&res)
        };
        let fuse = run(BooleanOp::Fuse);
        let common = run(BooleanOp::Common);
        let cut = run(BooleanOp::Cut);
        assert_close_loose(fuse + common, 16.0, 1e-3, "fuse + common");
        assert_close_loose(cut + common, 8.0, 1e-3, "cut + common");
        assert_close_loose(common, 2.0, 1e-3, "common");
    }
}

/// A box cut that overlaps a through bore only partially, with walls that may
/// be tangent to the bore and caps flush with the faces carrying its rim. The
/// flush cap's edge touches the rim circle tangentially, and that touch must
/// split both edges, or the result has a dangling edge.
#[test]
fn partial_box_cut_across_a_bore_handles_tangent_walls_and_flush_caps() {
    let plate_volume = 20.0 * 20.0 * 5.0 - PI * 4.0 * 5.0;
    // Area of the disk (r = 2 about (10, 10)) on the x >= 9 side.
    let disk_right = PI * 4.0 - (4.0 * (0.5_f64).acos() - 3.0_f64.sqrt());
    for (z0, z1, y0, y1) in [
        (0.0, 5.0, 8.0, 12.0),
        (0.0, 6.0, 7.0, 12.0),
        (0.0, 5.0, 7.0, 13.0),
        (-1.0, 6.0, 8.0, 12.0),
        (0.0, 5.0, 8.5, 11.5),
    ] {
        let mut topo = Topology::new();
        let plate = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(20.0, 20.0, 5.0));
        let bore = make_cylinder_solid(&mut topo, Point3::new(10.0, 10.0, 0.0), Direction3::Z, 2.0, 5.0);
        let cut = make_box_solid(&mut topo, Point3::new(9.0, y0, z0), Point3::new(13.0, y1, z1));
        let bored = boolean_solids(&topo, plate, bore, BooleanOp::Cut).unwrap();
        let result = chain_cut(&bored, &topo, cut);
        assert_valid_at_boolean_tolerance(&result);
        assert_eq!(result.solids.len(), 1);
        let depth = z1.min(5.0) - z0.max(0.0);
        let overlap = if y0 <= 8.0 && y1 >= 12.0 {
            disk_right
        } else {
            // Only the narrow-slot case: integrate the clipped disk numerically.
            let n = 20000;
            (0..n)
                .map(|i| {
                    let y = y0 + (y1 - y0) * (i as f64 + 0.5) / n as f64;
                    let half = (4.0 - (y - 10.0).powi(2)).max(0.0).sqrt();
                    ((10.0 + half) - (10.0 - half).max(9.0)).max(0.0) * (y1 - y0) / n as f64
                })
                .sum()
        };
        let removed = (4.0 * (y1 - y0) - overlap) * depth;
        assert_close_loose(result_volume(&result), plate_volume - removed, 1e-5, "partial bore cut");
    }
}

/// A post whose side is tangent to a plate's edge wall, sunk into or flush
/// with the plate. The tangent line imprinted on the wall ends inside it,
/// the post's rim touches the plate edge at a single point, and the kept top
/// face's loop touches itself there. Every operation must stay valid and
/// meshable, with exact volumes.
#[test]
fn post_tangent_to_a_plate_wall_fuses_cuts_and_meshes() {
    let plate_volume = 54.0 * 40.6 * 5.5;
    let disk = PI * 144.0;
    for (cx, z0) in [(255.0_f64, 146.5_f64), (255.0, 147.5), (256.0, 146.5)] {
        let sunk = (147.5 - z0).max(0.0);
        let post_volume = disk * (158.5 - z0);
        for (op, expected) in [
            (BooleanOp::Fuse, plate_volume + post_volume - disk * sunk),
            (BooleanOp::Cut, plate_volume - disk * sunk),
            (BooleanOp::Common, disk * sunk),
        ] {
            if expected <= 0.0 {
                continue;
            }
            let mut topo = Topology::new();
            let plate = make_box_solid(&mut topo, Point3::new(243.0, -20.3, 142.0), Point3::new(297.0, 20.3, 147.5));
            let post = make_cylinder_solid(&mut topo, Point3::new(cx, 0.0, z0), Direction3::Z, 12.0, 158.5 - z0);
            let result = boolean_solids(&topo, plate, post, op).unwrap();
            assert_valid_at_boolean_tolerance(&result);
            assert_close_loose(result_volume(&result), expected, 1e-9 * expected, &format!("{op:?} post at x={cx} z0={z0}"));
            cadpad_kernel::brep_mesh::mesh_topology(
                &result.topology,
                result.shape.unwrap(),
                cadpad_kernel::meshing::Deflection::new(0.1, 0.5),
            )
            .expect("tangent boolean result meshes");
        }
    }
}

/// Rounded windows cut one after another through a thin wall. From the
/// second cut on, each wall face already has holes, and a cycle bounded by
/// the face's outer loop must not be discarded just because its first
/// interior sample falls in an earlier window.
#[test]
fn successive_windows_through_a_wall_each_remove_their_area() {
    let corners = [
        (42.0, 19.0), (40.9343, 13.6424), (37.8995, 9.1005), (33.3576, 6.0657), (28.0, 5.0),
        (14.0, 5.0), (8.6424, 6.0657), (4.1005, 9.1005), (1.0657, 13.6424), (0.0, 19.0),
        (0.0, 38.0), (1.0657, 43.3576), (4.1005, 47.8995), (8.6424, 50.9343), (14.0, 52.0),
        (28.0, 52.0), (33.3576, 50.9343), (37.8995, 47.8995), (40.9343, 43.3576), (42.0, 38.0),
    ];
    let area = 0.5 * (0..corners.len())
        .map(|i| {
            let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        .abs();
    let mut topo = Topology::new();
    let wall = make_box_solid(&mut topo, Point3::new(221.0, 22.2, 0.0), Point3::new(421.0, 24.0, 60.0));
    let mut result = boolean_solids(&topo, wall, wall, BooleanOp::Common).unwrap();
    let full = 200.0 * 1.8 * 60.0;
    assert_close_loose(result_volume(&result), full, 1e-6, "wall");
    for (count, x0) in [249.0, 307.0, 365.0].into_iter().enumerate() {
        let ring: Vec<Point3> = corners.iter().map(|&(x, z)| Point3::new(x0 + x, -26.0, z)).collect();
        let window = make_prism_solid(&mut topo, &ring, Vector3::new(0.0, 52.0, 0.0));
        result = chain_cut(&result, &topo, window);
        assert_valid_at_boolean_tolerance(&result);
        let expected = full - (count + 1) as f64 * area * 1.8;
        assert_close_loose(result_volume(&result), expected, 1e-6, &format!("after window {}", count + 1));
    }
}


/// Fusing into a compound of separate solids adds the tool once, whether it
/// is clear of them, overlaps one, or bridges two.
#[test]
fn fuse_into_multi_solid_compound_adds_the_tool_once() {
    let mut topo = Topology::new();
    let a = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 10.0, 10.0));
    let b = make_box_solid(&mut topo, Point3::new(20.0, 0.0, 0.0), Point3::new(30.0, 10.0, 10.0));
    let pair = boolean_solids(&topo, a, b, BooleanOp::Fuse).unwrap();
    assert_close(result_volume(&pair), 2000.0, "two separate boxes");
    for (label, min, max, expected) in [
        ("clear of both", Point3::new(40.0, 0.0, 0.0), Point3::new(45.0, 10.0, 10.0), 2500.0),
        ("overlapping one", Point3::new(5.0, 0.0, 0.0), Point3::new(15.0, 10.0, 10.0), 2500.0),
        ("bridging both", Point3::new(5.0, 0.0, 0.0), Point3::new(25.0, 10.0, 10.0), 3000.0),
    ] {
        let tool = make_box_solid(&mut topo, min, max);
        let mut merged = pair.topology.clone();
        let tool = merged.append(&topo, tool);
        let result = boolean_solids(&merged, pair.shape.unwrap(), tool, BooleanOp::Fuse).unwrap();
        assert_valid_at_boolean_tolerance(&result);
        assert_close(result_volume(&result), expected, label);
    }
}

/// A bored (curved) solid is stitched with a separate shell or an enclosed
/// void; containment must hold for curved shells, not only planar ones.
#[test]
fn bored_solid_classifies_against_separate_and_enclosed_shells() {
    let mut topo = Topology::new();
    let block = make_box_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Point3::new(40.0, 40.0, 40.0));
    let bore = make_cylinder_solid(&mut topo, Point3::new(20.0, 20.0, -1.0), Direction3::Z, 4.0, 42.0);
    let bored = boolean_solids(&topo, block, bore, BooleanOp::Cut).unwrap();
    let bored_volume = 64000.0 - PI * 16.0 * 40.0;
    let beside = make_box_solid(&mut topo, Point3::new(50.0, 0.0, 0.0), Point3::new(60.0, 10.0, 10.0));
    let planar_void = make_box_solid(&mut topo, Point3::new(2.0, 2.0, 2.0), Point3::new(8.0, 8.0, 8.0));
    let curved_void = make_cylinder_solid(&mut topo, Point3::new(8.0, 8.0, 10.0), Direction3::Z, 3.0, 10.0);
    for (label, tool, op, expected, solids) in [
        ("separate box", beside, BooleanOp::Fuse, bored_volume + 1000.0, 2),
        ("enclosed box void", planar_void, BooleanOp::Cut, bored_volume - 216.0, 1),
        ("enclosed cylinder void", curved_void, BooleanOp::Cut, bored_volume - PI * 90.0, 1),
    ] {
        let mut merged = bored.topology.clone();
        let tool = merged.append(&topo, tool);
        let result = boolean_solids(&merged, bored.shape.unwrap(), tool, op).unwrap();
        assert_valid_at_boolean_tolerance(&result);
        assert_eq!(result.solids.len(), solids, "{label}");
        assert_close_loose(result_volume(&result), expected, 1e-9 * expected, label);
    }
}

// ---------------------------------------------------------------------------
// Regressions from real-world CAD parts (stringer native library)
// ---------------------------------------------------------------------------

fn stringer_chain(
    prev: &BooleanResult,
    tool_topo: &Topology,
    tool: Shape,
    op: BooleanOp,
) -> BooleanResult {
    let mut merged = prev.topology.clone();
    let root = prev.shape.unwrap();
    let tool = merged.append(tool_topo, tool);
    let res = boolean_solids(&merged, root, tool, op).expect("boolean op should succeed");
    assert_valid_at_boolean_tolerance(&res);
    res
}

fn stringer_extrude(
    topo: &mut Topology,
    pts: &[[f64; 2]],
    at: [f64; 3],
    axis: char,
    height: f64,
) -> Shape {
    use cadpad_kernel::surfaces::Plane;
    let (u, v, d) = match axis {
        'z' => (Vector3::X, Vector3::Y, Vector3::Z),
        'y' => (Vector3::X, Vector3::new(0.0, 0.0, -1.0), Vector3::Y),
        'x' => (Vector3::new(0.0, 0.0, -1.0), Vector3::Y, Vector3::X),
        _ => unreachable!(),
    };
    let origin = Point3::new(at[0], at[1], at[2]);
    let map = |uv: [f64; 2], s: f64| origin + u * uv[0] + v * uv[1] + d * s;
    let mut area = 0.0;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        area += a[0] * b[1] - b[0] * a[1];
    }
    let mut ring: Vec<[f64; 2]> = pts.to_vec();
    if area < 0.0 {
        ring.reverse();
    }
    let n = ring.len();
    let a_dir = u.cross(v);
    let up = a_dir.dot(d) > 0.0;
    let bot: Vec<Point3> = ring.iter().map(|&uv| map(uv, 0.0)).collect();
    let top: Vec<Point3> = ring.iter().map(|&uv| map(uv, height)).collect();
    let mut verts: Vec<(Point3, Shape)> = Vec::new();
    let mut get_v = |topo: &mut Topology, p: Point3| {
        if let Some((_, s)) = verts.iter().find(|(q, _)| q.distance(p) <= 5e-8) {
            return *s;
        }
        let s = topo.add_vertex(p);
        verts.push((p, s));
        s
    };
    let mut lines: Vec<(Shape, Shape, Shape)> = Vec::new();
    let mut get_l = |topo: &mut Topology, a: Point3, b: Point3| -> (Shape, bool) {
        let va = get_v(topo, a);
        let vb = get_v(topo, b);
        for &(sv, ev, e) in &lines {
            if sv.id() == va.id() && ev.id() == vb.id() {
                return (e, true);
            }
            if sv.id() == vb.id() && ev.id() == va.id() {
                return (e, false);
            }
        }
        let e = topo.add_line_edge(va, vb).unwrap();
        lines.push((va, vb, e));
        (e, true)
    };
    let mut faces = Vec::new();
    for (cap_top, pts_cap, outward) in [(false, &bot, d * -1.0), (true, &top, d)] {
        let plane = Plane::with_x_axis(
            origin + d * (if cap_top { height } else { 0.0 }),
            Direction3::new(outward).unwrap(),
            Direction3::new(u).unwrap(),
        )
        .unwrap();
        let along = outward.dot(a_dir) > 0.0;
        let idxs: Vec<usize> = if along { (0..n).collect() } else { (0..n).rev().collect() };
        let mut ws = Vec::new();
        for i in idxs {
            let j = if along { (i + 1) % n } else { (i + n - 1) % n };
            let (e, fwd) = get_l(topo, pts_cap[i], pts_cap[j]);
            ws.push(e.with_orientation(if fwd { Orientation::Forward } else { Orientation::Reversed }));
        }
        let w = topo.add_wire(&ws).unwrap();
        faces.push(topo.add_face(Some(surface_handle(SurfaceGeom::Plane(plane))), w, &[]).unwrap());
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let dx = ring[j][0] - ring[i][0];
        let dy = ring[j][1] - ring[i][1];
        let outward = u * dy + v * (-dx);
        let tangent = u * dx + v * dy;
        let plane = Plane::with_x_axis(
            bot[i],
            Direction3::new(outward).unwrap(),
            Direction3::new(tangent).unwrap(),
        )
        .unwrap();
        let corners = if up {
            [bot[i], bot[j], top[j], top[i]]
        } else {
            [bot[i], top[i], top[j], bot[j]]
        };
        let mut ws = Vec::new();
        for k in 0..4 {
            let (e, fwd) = get_l(topo, corners[k], corners[(k + 1) % 4]);
            ws.push(e.with_orientation(if fwd { Orientation::Forward } else { Orientation::Reversed }));
        }
        let w = topo.add_wire(&ws).unwrap();
        faces.push(topo.add_face(Some(surface_handle(SurfaceGeom::Plane(plane))), w, &[]).unwrap());
    }
    let sh = topo.add_shell(&faces).unwrap();
    topo.add_solid(&[sh]).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn stringer_helix_sweep(
    topo: &mut Topology,
    polygon: &[[f64; 2]],
    center: [f64; 3],
    axis_char: char,
    radius: f64,
    lead: f64,
    height: f64,
    handed: f64,
    start_angle_deg: f64,
) -> Shape {
    use cadpad_kernel::Curve;
    use cadpad_kernel::curves::Helix;
    use cadpad_kernel::math::Axis3;
    use cadpad_kernel::surfaces::{HelicalSurface, Plane};
    use std::f64::consts::TAU;

    let (u, v, n) = match axis_char {
        'z' => (Vector3::X, Vector3::Y, Vector3::Z),
        'x' => (Vector3::Y, Vector3::Z, Vector3::X),
        'y' => (Vector3::Z, Vector3::X, Vector3::Y),
        _ => unreachable!(),
    };
    let c = Point3::new(center[0], center[1], center[2]);
    let start_angle = start_angle_deg.to_radians();
    let rate = handed * TAU / lead;
    let ascending = handed > 0.0;
    let radial_at = |a: f64| u * a.cos() + v * a.sin();
    let at = |t: f64, p: [f64; 2]| {
        c + radial_at(start_angle + rate * t) * (radius + p[0]) + n * (t + p[1])
    };
    let nd = Direction3::new(n).unwrap();
    let axis = Axis3::new(c, nd);
    let x_axis = Direction3::new(radial_at(start_angle)).unwrap();
    let count = polygon.len();

    let mut verts: Vec<(Point3, Shape)> = Vec::new();
    let mut get_v = |topo: &mut Topology, p: Point3| {
        if let Some((_, s)) = verts.iter().find(|(q, _)| q.distance(p) <= 5e-8) {
            return *s;
        }
        let s = topo.add_vertex(p);
        verts.push((p, s));
        s
    };

    let mut helices = Vec::new();
    for &p in polygon {
        let origin = c + n * p[1];
        let helix = Helix::with_x_axis(Axis3::new(origin, nd), x_axis, radius + p[0], handed * lead).unwrap();
        let range = if ascending { (0.0, rate * height) } else { (rate * height, 0.0) };
        let sv = get_v(topo, helix.eval(range.0));
        let ev = get_v(topo, helix.eval(range.1));
        helices.push(topo.add_edge(curve_handle(CurveGeom::Helix(helix)), range, sv, ev).unwrap());
    }

    let mut line_edges: Vec<(Shape, Shape, Shape)> = Vec::new();
    let mut get_line = |topo: &mut Topology, a: Point3, b: Point3| -> (Shape, bool) {
        let va = get_v(topo, a);
        let vb = get_v(topo, b);
        for &(sv, ev, e) in &line_edges {
            if sv.id() == va.id() && ev.id() == vb.id() {
                return (e, true);
            }
            if sv.id() == vb.id() && ev.id() == va.id() {
                return (e, false);
            }
        }
        let e = topo.add_line_edge(va, vb).unwrap();
        line_edges.push((va, vb, e));
        (e, true)
    };

    let mut faces = Vec::new();
    for index in 0..count {
        let next = (index + 1) % count;
        let (a, b) = (polygon[index], polygon[next]);
        let surf = HelicalSurface::new(axis, x_axis, radius, lead, handed, height, [a, b]).unwrap();
        let outward_2d = [b[1] - a[1], -(b[0] - a[0])];
        let outward = radial_at(start_angle + rate * 0.5 * height) * outward_2d[0] + n * outward_2d[1];
        let natural = SurfaceGeom::Helical(surf.clone()).normal(0.5 * height, 0.5).unwrap();
        let reversed = natural.dot(outward) < 0.0;
        let (top_e, top_fwd) = get_line(topo, at(height, a), at(height, b));
        let (bot_e, bot_fwd) = get_line(topo, at(0.0, a), at(0.0, b));
        let along_u = |vv: f64| {
            if ascending {
                (Point2::new(0.0, vv), Point2::new(height, vv))
            } else {
                (Point2::new(height, vv), Point2::new(0.0, vv))
            }
        };
        let (ls, le) = along_u(0.0);
        let (hs, he) = along_u(1.0);
        let (tv0, tv1) = if top_fwd { (0.0, 1.0) } else { (1.0, 0.0) };
        let (bv0, bv1) = if bot_fwd { (0.0, 1.0) } else { (1.0, 0.0) };
        let mut uses = vec![
            (helices[index], ascending, ls, le),
            (top_e, top_fwd, Point2::new(height, tv0), Point2::new(height, tv1)),
            (helices[next], !ascending, hs, he),
            (bot_e, !bot_fwd, Point2::new(0.0, bv0), Point2::new(0.0, bv1)),
        ];
        if reversed {
            uses.reverse();
            for u in &mut uses {
                u.1 = !u.1;
            }
        }
        let wire_edges: Vec<Shape> = uses
            .iter()
            .map(|&(e, fwd, _, _)| e.with_orientation(if fwd { Orientation::Forward } else { Orientation::Reversed }))
            .collect();
        let wire = topo.add_wire(&wire_edges).unwrap();
        let face = topo.add_face(Some(surface_handle(SurfaceGeom::Helical(surf))), wire, &[]).unwrap();
        for &(e, fwd, p0, p1) in &uses {
            topo.attach_oriented_pcurve(
                face.id(),
                e.id(),
                if fwd { Orientation::Forward } else { Orientation::Reversed },
                ParameterCurve::line(p0, p1),
            )
            .unwrap();
        }
        faces.push(if reversed { face.reversed() } else { face });
    }
    for upper in [false, true] {
        let t = if upper { height } else { 0.0 };
        let (sin, cos) = (start_angle + rate * t).sin_cos();
        let tangent = u * (-sin) + v * cos;
        let outward = tangent * (if upper { handed } else { -handed });
        let mut pts: Vec<Point3> = polygon.iter().map(|&p| at(t, p)).collect();
        let mut newell = Vector3::ZERO;
        for i in 0..count {
            let p0 = pts[i];
            let p1 = pts[(i + 1) % count];
            newell = newell + Vector3::new(p0.x, p0.y, p0.z).cross(Vector3::new(p1.x, p1.y, p1.z));
        }
        if newell.dot(outward) < 0.0 {
            pts.reverse();
        }
        let plane = Plane::with_x_axis(
            pts[0],
            Direction3::new(outward).unwrap(),
            Direction3::new(radial_at(start_angle + rate * t)).unwrap(),
        )
        .unwrap();
        let mut wire_edges = Vec::with_capacity(count);
        for i in 0..count {
            let (e, fwd) = get_line(topo, pts[i], pts[(i + 1) % count]);
            wire_edges.push(e.with_orientation(if fwd { Orientation::Forward } else { Orientation::Reversed }));
        }
        let wire = topo.add_wire(&wire_edges).unwrap();
        faces.push(topo.add_face(Some(surface_handle(SurfaceGeom::Plane(plane))), wire, &[]).unwrap());
    }
    let shell = topo.add_shell(&faces).unwrap();
    topo.add_solid(&[shell]).unwrap()
}

/// Regression for `thrust_frame` (`rear_axle_boss` healed onto `side_pos`'s
/// slanted plane, tilting the z=157 edge by ~5.2e-6 mm). `scanline_samples`
/// previously started in that 5.2e-6 mm band and `classify_sample` matched a
/// perpendicular partner wall as `OnSame` while the second sample fell `In`.
#[test]
fn thrust_frame_healed_rear_axle_boss_fuse() {
    let side_pts = [
        [438.0, -96.0], [656.0, -96.0], [656.0, -175.0], [644.7647, -175.0],
        [639.0, -126.0], [610.0, -126.0], [604.0, -177.0], [593.0, -177.0],
        [593.0, -126.0], [438.0, -126.0],
    ];
    let rb_healed = [
        [642.647055714981, -157.0000052099969],
        [656.0, -157.0],
        [656.0, -175.0],
        [644.7647, -175.0],
    ];
    let mut topo = Topology::new();
    let side_pos = stringer_extrude(&mut topo, &side_pts, [0.0, 14.0, 0.0], 'y', 10.0);
    let side_neg = stringer_extrude(&mut topo, &side_pts, [0.0, -24.0, 0.0], 'y', 10.0);
    let front_lug = make_box_solid(&mut topo, Point3::new(438.0, -15.0, 96.0), Point3::new(450.0, 15.0, 129.0));
    let front_axle_boss = make_box_solid(&mut topo, Point3::new(593.0, -15.0, 156.2), Point3::new(604.0, 15.0, 177.0));
    let saddle = make_box_solid(&mut topo, Point3::new(594.0, -15.0, 101.0), Point3::new(609.0, 15.0, 132.0));
    let saddle_pocket = stringer_extrude(
        &mut topo,
        &[
            [593.9, 14.0], [594.0, 14.0], [596.0, 9.4], [598.1, 9.4], [598.1, 10.8],
            [610.6, 10.8], [610.6, -10.8], [598.1, -10.8], [598.1, -9.4], [596.0, -9.4],
            [594.0, -14.0], [593.9, -14.0],
        ],
        [0.0, 0.0, 106.5],
        'z',
        26.5,
    );
    let rear_axle_boss = stringer_extrude(&mut topo, &rb_healed, [0.0, -15.0, 0.0], 'y', 30.0);

    // Minimal 2-solid repro.
    let minimal = boolean_solids(&topo, side_pos, rear_axle_boss, BooleanOp::Fuse).unwrap();
    assert_valid_at_boolean_tolerance(&minimal);
    assert_eq!(minimal.solids.len(), 1);

    // Full feature chain.
    let r = boolean_solids(&topo, side_pos, side_neg, BooleanOp::Fuse).unwrap();
    assert_valid_at_boolean_tolerance(&r);
    let r = stringer_chain(&r, &topo, front_lug, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, front_axle_boss, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, saddle, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, saddle_pocket, BooleanOp::Cut);
    let r = stringer_chain(&r, &topo, rear_axle_boss, BooleanOp::Fuse);
    assert_eq!(r.solids.len(), 1);
}

/// Regression for `rotor_hub` (`clamp_pad_0_cap_0` fuse): `imprint_curved_overlap`
/// must carry existing `split_params` from `curve_surface_roots` so both faces
/// sharing a circle split at the same chord vertex.
#[test]
fn rotor_hub_clamp_pad_cap_fuse() {
    const OVAL: &[[f64; 2]] = &[
        [178.0, 0.0], [177.6189, 7.0635], [176.4772, 14.0968], [174.5798, 21.0698], [171.9348, 27.9525], [168.5536, 34.7155],
        [164.4506, 41.3298], [159.6433, 47.7672], [154.1525, 54.0], [148.0016, 60.0016], [141.2169, 65.7462], [133.8275, 71.2093],
        [125.865, 76.3675], [117.3636, 81.1987], [108.3595, 85.6822], [98.8915, 89.7987], [89.0, 93.5307], [78.7274, 96.8623],
        [68.1177, 99.779], [57.2162, 102.2685], [46.0698, 104.32], [34.7261, 105.9248], [23.2337, 107.076], [11.6418, 107.7688],
        [0.0, 108.0], [-11.6418, 107.7688], [-23.2337, 107.076], [-34.7261, 105.9248], [-46.0698, 104.32], [-57.2162, 102.2685],
        [-68.1177, 99.779], [-78.7274, 96.8623], [-89.0, 93.5307], [-98.8915, 89.7987], [-108.3595, 85.6822], [-117.3636, 81.1987],
        [-125.865, 76.3675], [-133.8275, 71.2093], [-141.2169, 65.7462], [-148.0016, 60.0016], [-154.1525, 54.0], [-159.6433, 47.7672],
        [-164.4506, 41.3298], [-168.5536, 34.7155], [-171.9348, 27.9525], [-174.5798, 21.0698], [-176.4772, 14.0968], [-177.6189, 7.0635],
        [-178.0, 0.0], [-177.6189, -7.0635], [-176.4772, -14.0968], [-174.5798, -21.0698], [-171.9348, -27.9525], [-168.5536, -34.7155],
        [-164.4506, -41.3298], [-159.6433, -47.7672], [-154.1525, -54.0], [-148.0016, -60.0016], [-141.2169, -65.7462], [-133.8275, -71.2093],
        [-125.865, -76.3675], [-117.3636, -81.1987], [-108.3595, -85.6822], [-98.8915, -89.7987], [-89.0, -93.5307], [-78.7274, -96.8623],
        [-68.1177, -99.779], [-57.2162, -102.2685], [-46.0698, -104.32], [-34.7261, -105.9248], [-23.2337, -107.076], [-11.6418, -107.7688],
        [-0.0, -108.0], [11.6418, -107.7688], [23.2337, -107.076], [34.7261, -105.9248], [46.0698, -104.32], [57.2162, -102.2685],
        [68.1177, -99.779], [78.7274, -96.8623], [89.0, -93.5307], [98.8915, -89.7987], [108.3595, -85.6822], [117.3636, -81.1987],
        [125.865, -76.3675], [133.8275, -71.2093], [141.2169, -65.7462], [148.0016, -60.0016], [154.1525, -54.0], [159.6433, 47.7672 * -1.0],
        [164.4506, -41.3298], [168.5536, -34.7155], [171.9348, -27.9525], [174.5798, -21.0698], [176.4772, -14.0968], [177.6189, -7.0635],
    ];
    const TAB_POS: &[[f64; 2]] = &[
        [177.1, 31.2], [176.9478, 31.9654], [176.5142, 32.6142], [175.8654, 33.0478], [175.1, 33.2],
        [122.0, 33.2], [121.2346, 33.0478], [120.5858, 32.6142], [120.1522, 31.9654], [120.0, 31.2],
        [120.0, -31.2], [120.1522, -31.9654], [120.5858, -32.6142], [121.2346, -33.0478], [122.0, -33.2],
        [175.1, -33.2], [175.8654, -33.0478], [176.5142, -32.6142], [176.9478, -31.9654], [177.1, -31.2],
    ];
    const TAB_NEG: &[[f64; 2]] = &[
        [-120.0, 31.2], [-120.1522, 31.9654], [-120.5858, 32.6142], [-121.2346, 33.0478], [-122.0, 33.2],
        [-175.1, 33.2], [-175.8654, 33.0478], [-176.5142, 32.6142], [-176.9478, 31.9654], [-177.1, 31.2],
        [-177.1, -31.2], [-176.9478, -31.9654], [-176.5142, -32.6142], [-175.8654, -33.0478], [-175.1, -33.2],
        [-122.0, -33.2], [-121.2346, -33.0478], [-120.5858, -32.6142], [-120.1522, -31.9654], [-120.0, -31.2],
    ];
    const PAD: &[[f64; 2]] = &[
        [86.3969, 38.3381], [83.2329, 42.3938], [79.7852, 46.2543], [76.0722, 49.9116], [72.1119, 53.3586], [67.9216, 56.5899],
        [63.5185, 59.6004], [58.9189, 62.386], [54.1394, 64.9427], [49.1959, 67.267], [44.1046, 69.3558], [38.8816, 71.2062],
        [33.5431, 72.8154], [28.1051, 74.1813], [22.5841, 75.3017], [16.9965, 76.1749], [11.3589, 76.7996], [5.6878, 77.1749],
        [0.0, 77.3], [-5.6878, 77.1749], [-11.3589, 76.7996], [-16.9965, 76.1749], [-22.5841, 75.3017], [-28.1051, 74.1813],
        [-33.5431, 72.8154], [-38.8816, 71.2062], [-44.1046, 69.3558], [-49.1959, 67.267], [-54.1394, 64.9427], [-58.9189, 62.386],
        [ -63.5185, 59.6004], [-67.9216, 56.5899], [-72.1119, 53.3586], [-76.0722, 49.9116], [-79.7852, 46.2543], [-83.2329, 42.3938],
        [-86.3969, 38.3381], [-58.4066, 17.9984], [-56.6831, 20.2068], [-54.7379, 22.3841], [-52.572, 24.5167], [-50.1886, 26.5906],
        [-47.5932, 28.5914], [-44.7935, 30.5052], [-41.7987, 32.3184], [-38.6202, 34.0183], [-35.2703, 35.5931], [-31.7631, 37.0317],
        [-28.1136, 38.3244], [-24.3376, 39.4625], [-20.4518, 40.4383], [-16.4736, 41.2455], [-12.4209, 41.8788], [-8.312, 42.334],
        [-4.1654, 42.6084], [0.0, 42.7], [4.1654, 42.6084], [8.312, 42.334], [12.4209, 41.8788], [16.4736, 41.2455],
        [20.4518, 40.4383], [24.3376, 39.4625], [28.1136, 38.3244], [31.7631, 37.0317], [35.2703, 35.5931], [38.6202, 34.0183],
        [41.7987, 32.3184], [44.7935, 30.5052], [47.5932, 28.5914], [50.1886, 26.5906], [52.572, 24.5167], [54.7379, 22.3841],
        [56.6831, 20.2068], [58.4066, 17.9984],
    ];
    let mut topo = Topology::new();
    let oval = stringer_extrude(&mut topo, OVAL, [0.0, 0.0, 0.0], 'z', 12.0);
    let tab_pos = stringer_extrude(&mut topo, TAB_POS, [0.0, 0.0, 0.0], 'z', 12.0);
    let tab_neg = stringer_extrude(&mut topo, TAB_NEG, [0.0, 0.0, 0.0], 'z', 12.0);
    let pad = stringer_extrude(&mut topo, PAD, [0.0, 0.0, -2.0], 'z', 2.0);
    let cap = make_cylinder_solid(&mut topo, Point3::new(72.401703, 28.168294, -2.0), Direction3::Z, 17.3, 2.0);

    let r = boolean_solids(&topo, oval, tab_pos, BooleanOp::Fuse).unwrap();
    assert_valid_at_boolean_tolerance(&r);
    let r = stringer_chain(&r, &topo, tab_neg, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, pad, BooleanOp::Fuse);
    // Final cap fuse triggers the coarse tolerance rung because chord vertex
    // (58.4066, 17.9984) sits 1.0059e-5 mm inside the r=17.3 cap cylinder.
    let mut merged = r.topology.clone();
    let cap_in = merged.append(&topo, cap);
    let r = boolean_solids(&merged, r.shape.unwrap(), cap_in, BooleanOp::Fuse).unwrap();
    cadpad_kernel::boolean::validate_boolean_result(&r.topology, r.shape.unwrap())
        .expect("rotor_hub cap fuse should pass validate_boolean_result");
    assert_eq!(r.solids.len(), 1);
}

/// Regression for `tower_cam_plate_return` (`slot_end` fuse): half-edge
/// departure angles in `split_curved_face_arrangement` must be measured from
/// the snapped shared node rather than the unsnapped curve endpoint.
#[test]
fn tower_cam_plate_return_slot_end_fuse() {
    const LOBE: &[[f64; 2]] = &[
        [0.0, -0.0], [-6.5257, 21.8058], [-5.8776, 21.9104], [-5.2289, 21.9958], [-4.5803, 22.062], [-3.9322, 22.1093],
        [-3.2853, 22.1375], [-2.64, 22.1469], [-1.997, 22.1376], [-1.3567, 22.1096], [-0.7198, 22.0632], [-0.0867, 21.9985],
        [0.542, 21.9158], [1.1659, 21.8151], [1.7843, 21.6968], [2.3969, 21.561], [3.0031, 21.4079], [3.6025, 21.238],
        [4.1945, 21.0513], [4.7787, 20.8483], [5.3547, 20.6291], [5.922, 20.3941], [6.4802, 20.1436], [7.0289, 19.878],
        [7.5676, 19.5976], [8.096, 19.3027], [8.6137, 18.9937], [9.1202, 18.671], [9.6154, 18.3349], [10.0987, 17.9859],
        [10.5699, 17.6243], [11.0287, 17.2506], [11.4747, 16.8652], [11.9077, 16.4684], [12.3273, 16.0608], [12.7334, 15.6428],
        [13.1256, 15.2148], [13.5037, 14.7772], [13.8676, 14.3306], [14.2169, 13.8753], [14.5515, 13.4119], [14.8713, 12.9408],
        [15.176, 12.4625], [15.4656, 11.9775], [15.7398, 11.4861], [15.9986, 10.989], [16.2418, 10.4866], [16.4694, 9.9794],
        [16.6813, 9.4678], [16.8775, 8.9523], [17.0578, 8.4335], [17.2223, 7.9118], [17.371, 7.3877], [17.5038, 6.8616],
        [17.6207, 6.3341], [17.7219, 5.8056], [17.8072, 5.2765], [17.8769, 4.7475], [17.9309, 4.2188], [17.9694, 3.6911],
        [17.9924, 3.1646], [18.0, 2.64],
    ];
    const ARM: &[[f64; 2]] = &[
        [0.6972, 7.9696], [-61.154, 12.377], [-62.3742, -1.5697], [-0.6972, -7.9696],
    ];
    const RLOBE: &[[f64; 2]] = &[
        [0.0, -0.0], [15.4291, 4.5259], [15.3878, 4.8517], [15.3395, 5.1779], [15.2841, 5.5045], [15.2218, 5.8313],
        [15.1524, 6.158], [15.0758, 6.4846], [14.9921, 6.811], [14.9013, 7.1368], [14.8033, 7.4621], [14.6981, 7.7865],
        [14.5857, 8.11], [14.466, 8.4324], [14.3392, 8.7535], [14.2051, 9.0732], [14.0638, 9.3913], [13.9152, 9.7076],
        [13.7595, 10.0219], [13.5966, 10.3342], [13.4265, 10.6442], [13.2492, 10.9517], [13.0648, 11.2566], [12.8733, 11.5588],
        [12.6748, 11.858], [12.4692, 12.1541], [12.2566, 12.4469], [12.0371, 12.7362], [11.8107, 13.022], [11.5775, 13.3039],
        [11.3374, 13.582], [11.0907, 13.8559], [10.8373, 14.1255], [10.5773, 14.3907], [10.3108, 14.6514], [10.0379, 14.9072],
        [9.7587, 15.1582], [9.4731, 15.404], [9.1814, 15.6447], [8.8836, 15.8799], [8.5798, 16.1096], [8.2701, 16.3337],
        [7.9547, 16.5518], [7.6336, 16.7641], [7.3069, 16.9701], [6.9748, 17.1699], [6.6373, 17.3633], [6.2946, 17.5501],
        [5.9469, 17.7302], [5.5942, 17.9035], [5.2367, 18.0699], [4.8746, 18.2291], [4.5079, 18.3811], [4.1368, 18.5258],
        [3.7615, 18.663], [3.382, 18.7927], [2.9987, 18.9147], [2.6115, 19.0288], [2.2207, 19.135], [1.8265, 19.2333],
        [1.4289, 19.3234], [1.0283, 19.4052], [0.6246, 19.4788], [0.2182, 19.5439], [-0.1908, 19.6006], [-0.6022, 19.6487],
        [-1.0159, 19.6881], [-1.4317, 19.7188], [-1.8493, 19.7407], [-2.2687, 19.7537], [-2.6895, 19.7578], [-3.1116, 19.7528],
        [-3.5349, 19.7389], [-3.9591, 19.7158], [-4.384, 19.6835], [-4.8094, 19.6421], [-5.2352, 19.5914], [-5.661, 19.5314],
        [-6.0868, 19.4622], [-6.5123, 19.3836], [-6.9373, 19.2957], [-7.3617, 19.1984],
    ];
    const SLOT: &[[f64; 2]] = &[
        [15.6996, 2.7132], [15.6962, 2.9834], [15.685, 3.3276], [15.6661, 3.6728], [15.6396, 4.0187], [15.6055, 4.3652],
        [15.5637, 4.7121], [15.5141, 5.0592], [15.4568, 5.4065], [15.3916, 5.7536], [15.3187, 6.1005], [15.2379, 6.4469],
        [15.1493, 6.7927], [15.0528, 7.1376], [14.9484, 7.4816], [14.8362, 7.8245], [14.7161, 8.166], [14.5881, 8.5059],
        [14.4523, 8.8442], [14.3087, 9.1805], [14.1572, 9.5148], [13.9979, 9.8469], [13.8309, 10.1765], [13.6561, 10.5035],
        [13.4736, 10.8277], [13.2834, 11.1489], [13.0856, 11.467], [12.8802, 11.7817], [12.6673, 12.0929], [12.447, 12.4004],
        [12.2192, 12.7041], [11.984, 13.0037], [11.7416, 13.299], [11.492, 13.59], [11.2353, 13.8763], [10.9715, 14.158],
        [10.7008, 14.4347], [10.4232, 14.7063], [10.1388, 14.9726], [9.8477, 15.2335], [9.5501, 15.4889], [9.246, 15.7384],
        [8.9355, 15.9821], [8.6188, 16.2196], [8.296, 16.451], [7.9671, 16.6759], [7.6324, 16.8943], [7.2919, 17.1061],
        [6.9458, 17.3109], [6.5942, 17.5088], [6.2373, 17.6996], [5.8752, 17.8831], [5.508, 18.0592], [5.1359, 18.2278],
        [4.7591, 18.3887], [4.3777, 18.5418], [3.9919, 18.687], [3.6018, 18.8242], [3.2076, 18.9532], [2.8095, 19.074],
        [2.4076, 19.1864], [2.0022, 19.2903], [1.5934, 19.3856], [1.1813, 19.4722], [0.7663, 19.5501], [0.3484, 19.6191],
        [-0.0722, 19.6791], [-0.4952, 19.7301], [-0.9205, 19.772], [-1.3478, 19.8047], [-1.777, 19.8281], [-2.2079, 19.8422],
        [-2.6402, 19.8469], [-3.0738, 19.8422], [-3.5084, 19.8279], [-3.9439, 19.8041], [-4.38, 19.7708], [-4.8165, 19.7278],
        [-5.2533, 19.6751], [-5.69, 19.6128], [-6.0543, 19.553], [-3.8714, 6.332], [-3.6511, 6.3688], [-3.5038, 6.3898],
        [-3.3573, 6.4075], [-3.2117, 6.4218], [-3.0671, 6.4329], [-2.9235, 6.4407], [-2.7811, 6.4454], [-2.6398, 6.4469],
        [-2.4998, 6.4454], [-2.3611, 6.4408], [-2.2238, 6.4333], [-2.0879, 6.4229], [-1.9536, 6.4097], [-1.8208, 6.3937],
        [-1.6897, 6.375], [-1.5602, 6.3536], [-1.4325, 6.3296], [-1.3065, 6.3031], [-1.1824, 6.2742], [-1.0601, 6.2429],
        [-0.9398, 6.2092], [-0.8214, 6.1733], [-0.7051, 6.1352], [-0.5908, 6.095], [-0.4786, 6.0528], [-0.3684, 6.0085],
        [-0.2605, 5.9624], [-0.1547, 5.9145], [-0.0511, 5.8648], [0.0503, 5.8134], [0.1494, 5.7605], [0.2462, 5.706],
        [0.3407, 5.65], [0.433, 5.5926], [0.5229, 5.534], [0.6104, 5.4741], [0.6956, 5.413], [0.7785, 5.3508],
        [0.859, 5.2877], [0.9371, 5.2235], [1.0129, 5.1586], [1.0863, 5.0928], [1.1573, 5.0262], [1.2259, 4.9591],
        [1.2922, 4.8913], [1.3561, 4.8231], [1.4177, 4.7544], [1.477, 4.6853], [1.5339, 4.6159], [1.5886, 4.5463],
        [1.6409, 4.4765], [1.691, 4.4066], [1.7388, 4.3366], [1.7844, 4.2667], [1.8279, 4.1969], [1.8691, 4.1272],
        [1.9082, 4.0578], [1.9452, 3.9886], [1.9801, 3.9197], [2.0129, 3.8512], [2.0437, 3.7832], [2.0726, 3.7157],
        [2.0994, 3.6487], [2.1244, 3.5824], [2.1475, 3.5166], [2.1688, 3.4516], [2.1883, 3.3874], [2.206, 3.3239],
        [2.2221, 3.2613], [2.2364, 3.1996], [2.2492, 3.1388], [2.2604, 3.079], [2.2701, 3.0202], [2.2784, 2.9624],
        [2.2852, 2.9058], [2.2907, 2.8502], [2.2948, 2.7958], [2.2978, 2.7425], [2.2995, 2.6905], [2.3004, 2.5668],
    ];
    let mut topo = Topology::new();
    let f0 = stringer_extrude(&mut topo, LOBE, [0.0, 5.2, 0.0], 'y', 7.0);
    let f1 = make_cylinder_solid(&mut topo, Point3::new(0.0, 5.2, 0.0), Direction3::Y, 8.5, 7.0);
    let f2 = stringer_extrude(&mut topo, ARM, [0.0, 5.2, 0.0], 'y', 7.0);
    let f3 = make_cylinder_solid(&mut topo, Point3::new(-61.7641, 5.2, -5.4037), Direction3::Y, 7.0, 7.0);
    let f4 = stringer_extrude(&mut topo, RLOBE, [0.0, 5.2, 0.0], 'y', 7.0);
    let f5 = stringer_extrude(&mut topo, SLOT, [0.0, 5.2, 0.0], 'y', 7.0);
    let f6 = make_cylinder_solid(&mut topo, Point3::new(-4.9628, 5.2, -12.9425), Direction3::Y, 6.7, 7.0);

    let r = boolean_solids(&topo, f0, f1, BooleanOp::Fuse).unwrap();
    assert_valid_at_boolean_tolerance(&r);
    let r = stringer_chain(&r, &topo, f2, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, f3, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, f4, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, f5, BooleanOp::Fuse);
    let r = stringer_chain(&r, &topo, f6, BooleanOp::Fuse);
    assert_eq!(r.solids.len(), 1);
}

/// Regression for `string_clamp_dowel` (`thread` cut): multi-turn helical
/// surface vs transverse trimmed cylinder must restrict the helical `u` domain
/// to overlapping slices and pad the cylinder domain so short branches entering
/// near a trim edge are found.
#[test]
fn string_clamp_dowel_helical_thread_cut() {
    let mut topo = Topology::new();
    let dowel = make_cylinder_solid(&mut topo, Point3::new(20.0, -11.0, 49.0), Direction3::Y, 7.0, 22.0);
    let flat = make_box_solid(&mut topo, Point3::new(13.0, -12.0, 41.0), Point3::new(26.4, 12.0, 57.0));
    let thread_pts = [[0.0, -0.4803], [0.69658, -0.07812], [0.69658, 0.07812], [0.0, 0.4803]];
    let thread = stringer_helix_sweep(
        &mut topo,
        &thread_pts,
        [11.75, 0.0, 49.0],
        'x',
        3.50342,
        1.25,
        16.25,
        1.0,
        0.0,
    );

    let r = boolean_solids(&topo, dowel, flat, BooleanOp::Common).unwrap();
    assert_valid_at_boolean_tolerance(&r);
    let r = stringer_chain(&r, &topo, thread, BooleanOp::Cut);
    assert_eq!(r.solids.len(), 1);
}

/// Regression for `tower_printed_M5x50_comb_bolt` (`thread` fuse):
/// 1) `compute_face_aabb` must enclose the full cylinder envelope of a
///    multi-turn helical surface instead of a sparse 16x16 UV grid.
/// 2) `intersect_curved_face_pair` must split a coincident circle intersection
///    curve at partner boundary-edge circle endpoints (e.g. cylinder seam).
#[test]
fn comb_bolt_helical_thread_fuse() {
    let mut topo = Topology::new();
    let head = make_cylinder_solid(&mut topo, Point3::new(0.0, 0.0, 0.0), Direction3::Z, 4.25, 5.0);
    let shank = make_cylinder_solid(&mut topo, Point3::new(0.0, 0.0, 5.0), Direction3::Z, 1.8825, 50.0);
    let thread_pts = [[0.0, -0.11968], [0.5675, -0.05], [0.5675, 0.05], [0.0, 0.6175]];
    let thread = stringer_helix_sweep(
        &mut topo,
        &thread_pts,
        [0.0, 0.0, 5.0],
        'z',
        1.8825,
        1.25,
        50.0,
        1.0,
        37.0,
    );

    let r = boolean_solids(&topo, head, shank, BooleanOp::Fuse).unwrap();
    assert_valid_at_boolean_tolerance(&r);
    let r = stringer_chain(&r, &topo, thread, BooleanOp::Fuse);
    assert_eq!(r.solids.len(), 1);
}
