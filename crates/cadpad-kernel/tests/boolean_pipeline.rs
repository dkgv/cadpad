use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Instant;

use cadpad_kernel::boolean::{
    BatchPolicy, BooleanOp, BooleanResult, BooleanStrategy, boolean_batch_cut,
    boolean_batch_cut_with_policy, boolean_solids, boolean_solids_with_strategy,
};
use cadpad_kernel::curves::Circle;
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, curve_handle, surface_handle};
use cadpad_kernel::math::{Direction3, Point2, Point3, Transform3, Vector3};
use cadpad_kernel::stitching::{EdgeFragment, FaceFragment, Stitcher};
use cadpad_kernel::surfaces::{Cylinder, ParameterCurve, Sphere};
use cadpad_kernel::topology::{Orientation, PlanarSurface, Shape, SurfaceHandle, Topology};
use cadpad_kernel::validity::{ValidityChecker, signed_shell_volume};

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
