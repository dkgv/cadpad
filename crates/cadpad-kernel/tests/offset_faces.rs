use std::f64::consts::{FRAC_PI_4, TAU};

use cadpad_kernel::math::{Direction3, Point3, Vector3};
use cadpad_kernel::offset::{
    AnalyticSurface, OffsetInputSurface, OffsetSurfaceKind, offset_analytic, offset_cone,
    offset_cylinder, offset_face, offset_nurbs, offset_plane, offset_sphere, offset_torus,
};
use cadpad_kernel::surfaces::{Cone, Cylinder, NurbsSurface, Plane, Sphere, Surface, Torus};
use cadpad_kernel::tolerance::LINEAR_TOLERANCE_MM;

fn assert_offset_matches_normal<S: Surface>(base: &S, offset: &dyn Surface, u: f64, v: f64, t: f64) {
    let p_base = base.eval(u, v);
    let n_base = base.normal(u, v).expect("regular surface normal");
    let p_off = offset.eval(u, v);
    let expected = p_base + n_base.as_vector() * t;
    assert!(
        p_off.distance(expected) <= LINEAR_TOLERANCE_MM,
        "offset point mismatch at ({u}, {v}) for t={t}: got {:?}, expected {:?}, err={}",
        p_off,
        expected,
        p_off.distance(expected)
    );
    let dist = p_off.distance(p_base);
    assert!(
        (dist - t.abs()).abs() <= LINEAR_TOLERANCE_MM,
        "offset distance mismatch at ({u}, {v}) for t={t}: got {dist}, expected {}",
        t.abs()
    );
}

#[test]
fn plane_offset_positive_and_negative() {
    let plane = Plane::new(
        Point3::new(1.0, -2.0, 3.0),
        Direction3::new(Vector3::new(1.0, 2.0, 2.0)).unwrap(),
    );
    for t in [2.5, -1.75] {
        let res = offset_plane(&plane, t);
        let OffsetSurfaceKind::Exact(AnalyticSurface::Plane(off)) = res.surface else {
            panic!("expected exact plane offset");
        };
        assert!(res.curvature_warnings.is_empty());
        for u in [-3.0, 0.0, 4.5] {
            for v in [-2.0, 1.0, 5.0] {
                assert_offset_matches_normal(&plane, &off, u, v, t);
            }
        }
    }
}

#[test]
fn cylinder_offset_positive_and_negative() {
    let cyl = Cylinder::new(
        Point3::new(0.0, 1.0, 0.0),
        Direction3::Z,
        5.0,
    )
    .unwrap();
    for t in [1.5, -2.25] {
        let res = offset_cylinder(&cyl, t);
        let OffsetSurfaceKind::Exact(AnalyticSurface::Cylinder(off)) = res.surface else {
            panic!("expected exact cylinder offset");
        };
        assert!((off.radius - (cyl.radius + t)).abs() <= LINEAR_TOLERANCE_MM);
        for i in 0..8 {
            let u = TAU * (i as f64 / 8.0);
            for v in [-2.0, 0.0, 3.0] {
                assert_offset_matches_normal(&cyl, &off, u, v, t);
            }
        }
    }
}

#[test]
fn cone_offset_positive_and_negative() {
    let cone = Cone::new(Point3::new(0.0, 0.0, 1.0), Direction3::Z, FRAC_PI_4).unwrap();
    let (sin_a, cos_a) = cone.half_angle.sin_cos();
    for t in [1.2, -0.8] {
        let res = offset_cone(&cone, t);
        let OffsetSurfaceKind::Exact(AnalyticSurface::Cone(off)) = res.surface else {
            panic!("expected exact cone offset");
        };
        let dv = t * (cos_a * cos_a) / sin_a;
        for i in 0..8 {
            let u = TAU * (i as f64 / 8.0);
            for v in [3.0, 5.0, 8.0] {
                let p_base = cone.eval(u, v);
                let n_base = cone.normal(u, v).unwrap();
                let p_off = off.eval(u, v + dv);
                let expected = p_base + n_base.as_vector() * t;
                assert!(
                    p_off.distance(expected) <= LINEAR_TOLERANCE_MM,
                    "cone offset mismatch at ({u}, {v}) for t={t}: err={}",
                    p_off.distance(expected)
                );
                assert!((p_off.distance(p_base) - t.abs()).abs() <= LINEAR_TOLERANCE_MM);
            }
        }
    }
}

#[test]
fn sphere_offset_positive_and_negative() {
    let sphere = Sphere::new(Point3::new(-1.0, 2.0, 0.5), Direction3::Z, 4.0).unwrap();
    for t in [1.25, -1.5] {
        let res = offset_sphere(&sphere, t);
        let OffsetSurfaceKind::Exact(AnalyticSurface::Sphere(off)) = res.surface else {
            panic!("expected exact sphere offset");
        };
        assert!((off.radius - (sphere.radius + t)).abs() <= LINEAR_TOLERANCE_MM);
        for i in 0..6 {
            let u = TAU * (i as f64 / 6.0);
            for v in [-FRAC_PI_4, 0.0, FRAC_PI_4] {
                assert_offset_matches_normal(&sphere, &off, u, v, t);
            }
        }
    }
}

#[test]
fn torus_offset_positive_and_negative() {
    let torus = Torus::new(Point3::ORIGIN, Direction3::Z, 6.0, 2.0).unwrap();
    for t in [0.75, -0.5] {
        let res = offset_torus(&torus, t);
        let OffsetSurfaceKind::Exact(AnalyticSurface::Torus(off)) = res.surface else {
            panic!("expected exact torus offset");
        };
        assert!((off.major_radius - torus.major_radius).abs() <= LINEAR_TOLERANCE_MM);
        assert!((off.minor_radius - (torus.minor_radius + t)).abs() <= LINEAR_TOLERANCE_MM);
        for i in 0..6 {
            let u = TAU * (i as f64 / 6.0);
            for j in 0..6 {
                let v = TAU * (j as f64 / 6.0);
                assert_offset_matches_normal(&torus, &off, u, v, t);
            }
        }
    }
}

#[test]
fn analytic_dispatch_via_offset_face() {
    let cyl = Cylinder::new(Point3::ORIGIN, Direction3::Z, 3.0).unwrap();
    let res = offset_face(
        &OffsetInputSurface::Analytic(AnalyticSurface::Cylinder(cyl)),
        1.0,
    );
    assert!(res.is_exact());
    let res2 = offset_analytic(&AnalyticSurface::Cylinder(cyl), -1.0);
    assert!(res2.is_exact());
}

#[test]
fn vanishing_radius_cases_return_vanished() {
    let cyl = Cylinder::new(Point3::ORIGIN, Direction3::Z, 3.0).unwrap();
    assert!(offset_cylinder(&cyl, -3.0).is_vanished());
    assert!(offset_cylinder(&cyl, -4.5).is_vanished());
    assert!(offset_cylinder(&cyl, -3.0 + 0.5 * LINEAR_TOLERANCE_MM).is_vanished());

    let sphere = Sphere::new(Point3::ORIGIN, Direction3::Z, 2.5).unwrap();
    assert!(offset_sphere(&sphere, -2.5).is_vanished());
    assert!(offset_sphere(&sphere, -3.0).is_vanished());
    assert!(offset_sphere(&sphere, -2.5 + 0.5 * LINEAR_TOLERANCE_MM).is_vanished());

    let torus = Torus::new(Point3::ORIGIN, Direction3::Z, 8.0, 1.5).unwrap();
    assert!(offset_torus(&torus, -1.5).is_vanished());
    assert!(offset_torus(&torus, -2.0).is_vanished());
    assert!(offset_torus(&torus, -1.5 + 0.5 * LINEAR_TOLERANCE_MM).is_vanished());
}

fn gentle_bicubic_patch() -> NurbsSurface {
    let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let mut cps = vec![vec![Point3::ORIGIN; 4]; 4];
    for i in 0..4 {
        let x = i as f64 * 4.0;
        for j in 0..4 {
            let y = j as f64 * 4.0;
            // Mild dome: gentle curvature (|k| << 1)
            let dx = (x - 6.0) / 6.0;
            let dy = (y - 6.0) / 6.0;
            let z = 0.5 * (1.0 - 0.3 * (dx * dx + dy * dy));
            cps[i][j] = Point3::new(x, y, z);
        }
    }
    NurbsSurface::new(3, 3, knots.clone(), knots, cps).unwrap()
}

#[test]
fn nurbs_patch_offset_matches_distance_within_f2() {
    let patch = gentle_bicubic_patch();
    for t in [0.4, -0.3] {
        let res = offset_nurbs(&patch, t);
        let OffsetSurfaceKind::Approximated(ref fitted) = res.surface else {
            panic!("expected approximated NURBS offset");
        };
        assert!(
            res.curvature_warnings.is_empty(),
            "unexpected curvature warnings on gentle patch: {:?}",
            res.curvature_warnings
        );
        // Sample a dense 25x25 grid including points between interpolation nodes.
        let samples = 25;
        for i in 0..samples {
            let u = i as f64 / (samples - 1) as f64;
            for j in 0..samples {
                let v = j as f64 / (samples - 1) as f64;
                assert_offset_matches_normal(&patch, fitted, u, v, t);
            }
        }
    }
}

#[test]
fn nurbs_tight_radius_patch_flags_curvature_warnings() {
    // Construct a tight-radius cubic Bezier patch curving with radius ~0.4 mm
    // along u (so |k_max| ~ 2.5 mm^-1), and offset by t = 1.5 mm (1/|t| = 0.667).
    let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let r = 0.4;
    let c = 0.5522847498 * r; // cubic Bezier quarter-circle approximation
    let u_profile = [
        (r, 0.0),
        (r, c),
        (c, r),
        (0.0, r),
    ];
    let mut cps = vec![vec![Point3::ORIGIN; 4]; 4];
    for (i, &(x, z)) in u_profile.iter().enumerate() {
        for j in 0..4 {
            let y = j as f64 * 1.0;
            cps[i][j] = Point3::new(x, y, z);
        }
    }
    let tight_patch = NurbsSurface::new(3, 3, knots.clone(), knots, cps).unwrap();

    // Verify the base patch actually has |k| > 1 / 1.5
    let curv = tight_patch.curvatures(0.5, 0.5);
    let k_abs = curv.principal.0.abs().max(curv.principal.1.abs());
    assert!(
        k_abs > 1.0 / 1.5,
        "expected tight curvature > 1/1.5, got {k_abs}"
    );

    let res = offset_nurbs(&tight_patch, 1.5);
    assert!(res.is_approximated());
    assert!(
        !res.curvature_warnings.is_empty(),
        "expected curvature warnings when |k_max| > 1/|t|"
    );
    // Also verify every flagged (u, v) actually has curvature > 1/|t|
    for &(u, v) in &res.curvature_warnings {
        let c_uv = tight_patch.curvatures(u, v);
        let k_uv = c_uv.principal.0.abs().max(c_uv.principal.1.abs());
        assert!(k_uv > 1.0 / 1.5);
    }
}
