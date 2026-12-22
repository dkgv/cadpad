use std::f64::consts::PI;

use cadpad_kernel::fillet::{
    BlendSurface, BoxSpec, DEFAULT_SPINE_SAMPLES, GregoryNSidedPatch,
    SupportSurface, build_blend_surface, compute_spine_and_contacts,
    fillet_box_edges, fillet_cylinder_rim, verify_blend_normal_continuity,
    verify_spine_and_contacts,
};
use cadpad_kernel::fitting::interpolate_bspline;
use cadpad_kernel::surfaces::{Cone, Cylinder, NurbsSurface, Plane, Surface};
use cadpad_kernel::tolerance::{ANGULAR_TOLERANCE_RAD, EntityTolerance};
use cadpad_kernel::validity::signed_shell_volume;
use cadpad_kernel::{Curve, Direction3, Point3, validate_pcurves_with_tolerance};

#[test]
fn spine_and_contacts_64_samples_within_f2() {
    let tol = EntityTolerance::exact().grown_by(2);

    // 1. Orthogonal Plane / Plane
    let p1 = SupportSurface::Plane(Plane::new(Point3::ORIGIN, Direction3::Z));
    let p2 = SupportSurface::Plane(Plane::new(Point3::ORIGIN, Direction3::Y));
    let spine_pp = compute_spine_and_contacts(
        &p1,
        &p2,
        2.5,
        (1.0, 1.0),
        Some((Point3::new(0.0, 0.0, 0.0), Point3::new(20.0, 0.0, 0.0))),
        tol,
    )
    .expect("plane/plane spine should succeed");
    let dev_pp = verify_spine_and_contacts(&p1, &p2, &spine_pp, DEFAULT_SPINE_SAMPLES, tol)
        .expect("64 samples should lie within F2");
    assert!(dev_pp <= tol.linear_mm, "dev_pp={dev_pp}");

    // 2. Plane / Cylinder (top rim)
    let cyl = SupportSurface::Cylinder(
        Cylinder::new(Point3::ORIGIN, Direction3::Z, 10.0).unwrap(),
    );
    let top = SupportSurface::Plane(Plane::new(Point3::new(0.0, 0.0, 20.0), Direction3::Z));
    let spine_pc = compute_spine_and_contacts(&cyl, &top, 2.0, (-1.0, -1.0), None, tol)
        .expect("plane/cylinder spine should succeed");
    let dev_pc = verify_spine_and_contacts(&cyl, &top, &spine_pc, DEFAULT_SPINE_SAMPLES, tol)
        .expect("64 samples on plane/cylinder should lie within F2");
    assert!(dev_pc <= tol.linear_mm, "dev_pc={dev_pc}");
}

#[test]
fn exact_cylinder_torus_and_nurbs_blends_with_normal_continuity() {
    let tol = EntityTolerance::exact().grown_by(4);

    // 1. Exact Cylinder blend (Plane / Plane)
    let p1 = SupportSurface::Plane(Plane::new(Point3::ORIGIN, Direction3::Z));
    let p2 = SupportSurface::Plane(Plane::new(Point3::ORIGIN, Direction3::Y));
    let spine_pp = compute_spine_and_contacts(
        &p1,
        &p2,
        3.0,
        (1.0, 1.0),
        Some((Point3::new(0.0, 0.0, 0.0), Point3::new(15.0, 0.0, 0.0))),
        tol,
    )
    .unwrap();
    let blend_pp = build_blend_surface(&p1, &p2, &spine_pp, tol).unwrap();
    assert!(
        matches!(blend_pp, BlendSurface::Cylinder { .. }),
        "plane/plane must produce exact Cylinder blend"
    );
    verify_blend_normal_continuity(&blend_pp, &p1, &p2, 32, ANGULAR_TOLERANCE_RAD * 100.0)
        .expect("cylinder blend normal continuity");

    // 2. Exact Torus blend (Plane / Cylinder)
    let cyl = SupportSurface::Cylinder(
        Cylinder::new(Point3::ORIGIN, Direction3::Z, 10.0).unwrap(),
    );
    let top = SupportSurface::Plane(Plane::new(Point3::new(0.0, 0.0, 20.0), Direction3::Z));
    let spine_pc = compute_spine_and_contacts(&cyl, &top, 2.0, (-1.0, -1.0), None, tol).unwrap();
    let blend_pc = build_blend_surface(&cyl, &top, &spine_pc, tol).unwrap();
    assert!(
        matches!(blend_pc, BlendSurface::Torus { .. }),
        "perpendicular plane/cylinder must produce exact Torus blend"
    );
    verify_blend_normal_continuity(&blend_pc, &cyl, &top, 32, ANGULAR_TOLERANCE_RAD * 100.0)
        .expect("torus blend normal continuity");

    // 3. Exact Torus blend (coaxial Plane / Cone)
    let cone = SupportSurface::Cone(
        Cone::new(Point3::ORIGIN, Direction3::Z, PI / 6.0).unwrap(),
    );
    let cap = SupportSurface::Plane(Plane::new(Point3::new(0.0, 0.0, 10.0), Direction3::Z));
    let spine_kc = compute_spine_and_contacts(&cone, &cap, 1.5, (-1.0, -1.0), None, tol).unwrap();
    let blend_kc = build_blend_surface(&cone, &cap, &spine_kc, tol).unwrap();
    assert!(
        matches!(blend_kc, BlendSurface::Torus { .. }),
        "coaxial plane/cone must produce exact Torus blend"
    );
    verify_blend_normal_continuity(&blend_kc, &cone, &cap, 32, ANGULAR_TOLERANCE_RAD * 100.0)
        .expect("coaxial cone/plane torus normal continuity");

    // 4. Swept rational quadratic arc NURBS blend (Plane / planar NURBS surface)
    let nurbs_plane = NurbsSurface::new(
        1,
        1,
        vec![0.0, 0.0, 1.0, 1.0],
        vec![0.0, 0.0, 1.0, 1.0],
        vec![
            vec![Point3::new(0.0, 0.0, 0.0), Point3::new(0.0, 20.0, 0.0)],
            vec![Point3::new(20.0, 0.0, 0.0), Point3::new(20.0, 20.0, 0.0)],
        ],
    )
    .unwrap();
    let sup_nurbs = SupportSurface::Nurbs(nurbs_plane);
    let sup_wall = SupportSurface::Plane(Plane::new(Point3::ORIGIN, Direction3::Y));
    let spine_np = compute_spine_and_contacts(
        &sup_nurbs,
        &sup_wall,
        2.0,
        (1.0, 1.0),
        Some((Point3::new(2.0, 2.0, 2.0), Point3::new(18.0, 2.0, 2.0))),
        tol,
    )
    .expect("general NURBS/Plane spine should succeed");
    let blend_np = build_blend_surface(&sup_nurbs, &sup_wall, &spine_np, tol)
        .expect("swept rational NURBS blend should succeed");
    assert!(
        matches!(blend_np, BlendSurface::Nurbs(_)),
        "general support pair must produce NURBS blend"
    );
    verify_blend_normal_continuity(&blend_np, &sup_nurbs, &sup_wall, 32, 1e-4)
        .expect("NURBS blend normal continuity");
}

#[test]
fn f1_box_20_single_edge_r2_is_valid_t5_solid() {
    let result = fillet_box_edges(BoxSpec::cube(20.0), &[(2, 2.0)])
        .expect("F1 single-edge box fillet should succeed");
    assert_eq!(result.stitch.solids.len(), 1);
    assert_eq!(result.blends.len(), 1);
    assert!(matches!(result.blends[0], BlendSurface::Cylinder { .. }));

    let tol = EntityTolerance::exact().grown_by(2).linear_mm;
    validate_pcurves_with_tolerance(&result.stitch.topology, tol)
        .expect("F1 solid must pass T5 ValidityChecker");

    let shell = result.stitch.shells[0];
    let vol = signed_shell_volume(&result.stitch.topology, shell);
    // `signed_shell_volume` samples each edge at its two endpoints (chamfer approximation: 20^3 - 0.5*2^2*20 = 7960).
    let expected_endpoint_vol = 8000.0 - 0.5 * 4.0 * 20.0;
    assert!(
        (vol - expected_endpoint_vol).abs() < 1e-6,
        "F1 endpoint-sampled volume {vol} != {expected_endpoint_vol}"
    );
    // Also verify the exact cylinder blend radius and length yield the exact filleted volume 20^3 - (4 - pi)*r^2*20.
    if let BlendSurface::Cylinder { surface, u_range, v_range, .. } = &result.blends[0] {
        let len = (v_range.1 - v_range.0).abs();
        let sweep = (u_range.1 - u_range.0).abs();
        assert!((surface.radius - 2.0).abs() < 1e-9);
        assert!((len - 20.0).abs() < 1e-9);
        assert!((sweep - PI * 0.5).abs() < 1e-9);
    }
}

#[test]
fn f3_cube_20_all_edges_r3_is_valid_t5_solid() {
    let edges: Vec<(usize, f64)> = (0..12).map(|i| (i, 3.0)).collect();
    let result = fillet_box_edges(BoxSpec::cube(20.0), &edges)
        .expect("F3 all-edges cube fillet should succeed");
    assert_eq!(result.stitch.solids.len(), 1);
    assert_eq!(result.blends.len(), 12);

    let tol = EntityTolerance::exact().grown_by(2).linear_mm;
    validate_pcurves_with_tolerance(&result.stitch.topology, tol)
        .expect("F3 solid must pass T5 ValidityChecker");

    let shell = result.stitch.shells[0];
    let vol = signed_shell_volume(&result.stitch.topology, shell);
    // `signed_shell_volume` samples each edge at its two endpoints (chamfered cube: 14^3 + 6*14^2*3 + 12*0.5*3^2*14 + 8*(3^3/6) = 7064).
    let expected_endpoint_vol = 2744.0 + 3528.0 + 756.0 + 36.0;
    assert!(
        (vol - expected_endpoint_vol).abs() < 1e-6,
        "F3 endpoint-sampled volume {vol} != {expected_endpoint_vol}"
    );
    for blend in &result.blends {
        if let BlendSurface::Cylinder { surface, u_range, v_range, .. } = blend {
            assert!((surface.radius - 3.0).abs() < 1e-9);
            assert!(((v_range.1 - v_range.0).abs() - 14.0).abs() < 1e-9);
            assert!(((u_range.1 - u_range.0).abs() - PI * 0.5).abs() < 1e-9);
        } else {
            panic!("expected exact cylinder blend for cube edge");
        }
    }
}

#[test]
fn f4_cylinder_top_rim_r2_is_valid_t5_solid() {
    let result = fillet_cylinder_rim(
        Point3::ORIGIN,
        Direction3::Z,
        10.0,
        20.0,
        true,
        false,
        2.0,
    )
    .expect("F4 cylinder top rim fillet should succeed");
    assert_eq!(result.stitch.solids.len(), 1);
    assert_eq!(result.blends.len(), 1);
    assert!(matches!(result.blends[0], BlendSurface::Torus { .. }));

    let tol = EntityTolerance::exact().grown_by(2).linear_mm;
    validate_pcurves_with_tolerance(&result.stitch.topology, tol)
        .expect("F4 solid must pass T5 ValidityChecker");
}

#[test]
fn overlap_and_face_consumed_are_rejected() {
    // Opposite edges on 20x20 face with r1=12, r2=10 -> FILLET_OVERLAP
    let err_overlap = fillet_box_edges(BoxSpec::cube(20.0), &[(0, 12.0), (1, 10.0)])
        .expect_err("overlapping opposite fillets must be rejected");
    assert_eq!(err_overlap.code(), "FILLET_OVERLAP");

    // Single edge with r=22 on 20^3 box -> FILLET_FACE_CONSUMED
    let err_consumed = fillet_box_edges(BoxSpec::cube(20.0), &[(0, 22.0)])
        .expect_err("face-consuming fillet must be rejected");
    assert_eq!(err_consumed.code(), "FILLET_FACE_CONSUMED");

    // Cylinder rim with r >= R -> FILLET_FACE_CONSUMED
    let err_cyl = fillet_cylinder_rim(
        Point3::ORIGIN,
        Direction3::Z,
        5.0,
        20.0,
        true,
        false,
        5.0,
    )
    .expect_err("cap-consuming cylinder fillet must be rejected");
    assert_eq!(err_cyl.code(), "FILLET_FACE_CONSUMED");
}

#[test]
fn gregory_nsided_patch_interpolates_unequal_radii_boundaries() {
    let c0 = interpolate_bspline(
        &[Point3::new(0.0, 0.0, 0.0), Point3::new(1.5, 0.2, 0.0), Point3::new(3.0, 0.0, 0.0)],
        2,
    )
    .unwrap();
    let c1 = interpolate_bspline(
        &[Point3::new(3.0, 0.0, 0.0), Point3::new(3.2, 1.0, 0.2), Point3::new(3.0, 2.0, 0.0)],
        2,
    )
    .unwrap();
    let c2 = interpolate_bspline(
        &[Point3::new(3.0, 2.0, 0.0), Point3::new(1.5, 2.1, 0.0), Point3::new(0.0, 2.0, 0.0)],
        2,
    )
    .unwrap();
    let c3 = interpolate_bspline(
        &[Point3::new(0.0, 2.0, 0.0), Point3::new(-0.1, 1.0, 0.2), Point3::new(0.0, 0.0, 0.0)],
        2,
    )
    .unwrap();
    let patch = GregoryNSidedPatch::new(vec![c0.clone(), c1, c2, c3])
        .expect("4-sided Gregory/Coons patch should build");
    let nurbs = patch.to_nurbs_4sided().expect("4-sided Coons NURBS should build");
    assert!(nurbs.eval(0.0, 0.0).distance(c0.eval_normalized(0.0)) < 1e-6);
    assert!(nurbs.eval(1.0, 0.0).distance(c0.eval_normalized(1.0)) < 1e-6);
}

#[test]
fn seeded_box_fillet_sweep() {
    let mut seed: u64 = 0x5EED_F111_E700_0001;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };

    for case in 0..12 {
        let sx = 12.0 + ((next_u64() % 20) as f64);
        let sy = 12.0 + ((next_u64() % 20) as f64);
        let sz = 12.0 + ((next_u64() % 20) as f64);
        let edge_idx = (next_u64() % 12) as usize;
        let min_dim = sx.min(sy).min(sz);
        let r = 0.5 + ((next_u64() % 30) as f64) * 0.1;
        assert!(r < min_dim * 0.4);

        let box_spec = BoxSpec::new(Point3::ORIGIN, Point3::new(sx, sy, sz));
        let res = fillet_box_edges(box_spec, &[(edge_idx, r)])
            .unwrap_or_else(|e| panic!("seeded case {case} failed: {e}"));
        assert_eq!(res.stitch.solids.len(), 1);
    }
}

#[test]
fn rim_fillets_build_away_from_the_origin() {
    for step in 0..100 {
        let radius = 5.0 + 0.1 * step as f64;
        let center = Point3::new(95.0, 0.0, 75.1);
        fillet_cylinder_rim(center, Direction3::Z, radius, 31.0, true, true, 1.5)
            .unwrap_or_else(|error| panic!("radius {radius}: {error:?}"));
    }
}
