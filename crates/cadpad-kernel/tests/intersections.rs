use std::f64::consts::{FRAC_1_SQRT_2, PI, SQRT_2, TAU};

use cadpad_kernel::closest::closest_point_on_surface;
use cadpad_kernel::curves::{
    BSplineCurve, BezierCurve, Circle, Curve, Line,
};
use cadpad_kernel::intersection::*;
use cadpad_kernel::math::{
    Axis3, Direction3, Point3, Transform3, Vector3,
};
use cadpad_kernel::surfaces::{
    Cone, Cylinder, ExtrusionSurface, NurbsSurface, OffsetSurface, Plane, RevolutionSurface,
    Sphere, Surface,
};
use cadpad_kernel::tolerance::{CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};

const TABLE_TOL: f64 = 1e-9;

fn direction(vector: Vector3) -> Direction3 {
    Direction3::new(vector).expect("non-zero direction")
}

fn vec3(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3::new(x, y, z)
}

fn point3(x: f64, y: f64, z: f64) -> Point3 {
    Point3::new(x, y, z)
}

fn rigid_motions() -> [Transform3; 3] {
    let axis = direction(vec3(1.0, 2.0, 3.0));
    [
        Transform3::IDENTITY,
        Transform3::from_axis_angle(axis, 37.0_f64.to_radians()),
        Transform3::from_translation(vec3(1.0e4, -1.0e4, 1.0e4)),
    ]
}

fn assert_close(actual: f64, expected: f64, tol: f64, label: &str) {
    let scale = expected.abs().max(1.0);
    let error = (actual - expected).abs();
    assert!(
        error <= tol * scale,
        "{label}: actual {actual:.17e} expected {expected:.17e} error {error:e}"
    );
}

fn assert_point_close(actual: Point3, expected: Point3, tol: f64, label: &str) {
    assert_close(actual.x, expected.x, tol, &format!("{label}.x"));
    assert_close(actual.y, expected.y, tol, &format!("{label}.y"));
    assert_close(actual.z, expected.z, tol, &format!("{label}.z"));
}

fn assert_parallel(actual: Vector3, expected: Vector3, tol: f64, label: &str) {
    let expected = direction(expected).as_vector();
    let actual_len = actual.length();
    assert!(actual_len > 0.0, "{label}: zero direction");
    let actual = actual / actual_len;
    let cross = actual.cross(expected).length();
    assert!(
        cross <= tol,
        "{label}: directions not parallel, cross {cross:e} actual {actual:?} expected {expected:?}"
    );
}

fn assert_unit(actual: Direction3, label: &str) {
    let length = actual.as_vector().length();
    assert_close(length, 1.0, TABLE_TOL, &format!("{label}.unit"));
}

// ---------------------------------------------------------------------------
// G5: curve–curve
// ---------------------------------------------------------------------------

fn sum_of_residuals(result: &CurveCurveIntersection) -> Vec<f64> {
    match result {
        CurveCurveIntersection::Points(points) => {
            points.iter().map(|point| point.residual).collect()
        }
        _ => Vec::new(),
    }
}

#[test]
fn line_line_intersections_cover_crossing_skew_and_coincident() {
    let x_axis = Line::new(point3(0.0, 0.0, 0.0), Direction3::X);
    let y_axis = Line::new(point3(0.0, 0.0, 0.0), Direction3::Y);
    match intersect_line_line(&x_axis, &y_axis) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 0.0, 0.0), TABLE_TOL, "cross");
            assert_close(points[0].param_a, 0.0, TABLE_TOL, "param along x");
            assert_eq!(points[0].residual, 0.0);
        }
        other => panic!("expected one point, got {other:?}"),
    }

    let crossing = Line::new(point3(2.5, -3.0, 1.0), Direction3::Z);
    let vertical = Line::new(point3(2.5, -3.0, 7.0), Direction3::Z);
    match intersect_line_line(&crossing, &vertical) {
        CurveCurveIntersection::Overlap(CurveOverlap::CoincidentLines) => {}
        other => panic!("expected coincident lines, got {other:?}"),
    }

    let parallel = Line::new(point3(0.0, 1.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_line(&x_axis, &parallel),
        CurveCurveIntersection::Empty
    );

    let skew = Line::new(point3(0.0, 0.0, 1.0), Direction3::Y);
    assert_eq!(
        intersect_line_line(&x_axis, &skew),
        CurveCurveIntersection::Empty
    );
}

#[test]
fn line_circle_and_line_arc_root_counts_match_closed_forms() {
    let circle = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let secant = Line::new(point3(-5.0, 0.0, 0.0), Direction3::X);
    match intersect_line_circle(&secant, &circle) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            assert_point_close(points[0].point, point3(-2.0, 0.0, 0.0), TABLE_TOL, "s0");
            assert_point_close(points[1].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "s1");
            for residual in sum_of_residuals(&CurveCurveIntersection::Points(points.clone())) {
                assert!(residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two secant points, got {other:?}"),
    }

    let tangent = Line::new(point3(0.0, 2.0, 0.0), Direction3::X);
    match intersect_line_circle(&tangent, &circle) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 2.0, 0.0), TABLE_TOL, "tangent");
            assert!(points[0].residual <= LINEAR_TOLERANCE_MM);
        }
        other => panic!("expected one tangent point, got {other:?}"),
    }

    let miss = Line::new(point3(0.0, 3.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_circle(&miss, &circle),
        CurveCurveIntersection::Empty
    );

    let arc = circle.arc(0.0, PI / 2.0);
    let chord = Line::new(point3(-5.0, 0.0, 0.0), Direction3::X);
    match intersect_line_arc(&chord, &arc) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(-2.0, 0.0, 0.0), TABLE_TOL, "arc end");
        }
        other => panic!("expected one arc point, got {other:?}"),
    }
    let miss_line = Line::new(point3(-5.0, 3.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_arc(&miss_line, &arc),
        CurveCurveIntersection::Empty
    );
}

#[test]
fn circle_circle_root_counts_match_closed_forms() {
    let first = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let second = Circle::new(point3(2.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    match intersect_circle_circle(&first, &second) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert_point_close(
                    point.point,
                    point3(1.0, if point.point.y > 0.0 { 3.0_f64.sqrt() } else { -3.0_f64.sqrt() }, 0.0),
                    TABLE_TOL,
                    "circle pair",
                );
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two points, got {other:?}"),
    }

    let tangent = Circle::new(point3(4.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    match intersect_circle_circle(&first, &tangent) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "external tangent");
        }
        other => panic!("expected tangent point, got {other:?}"),
    }

    let inner_tangent = Circle::new(point3(1.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap();
    match intersect_circle_circle(&first, &inner_tangent) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "internal tangent");
        }
        other => panic!("expected internal tangent point, got {other:?}"),
    }

    let disjoint = Circle::new(point3(5.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    assert_eq!(
        intersect_circle_circle(&first, &disjoint),
        CurveCurveIntersection::Empty
    );
    let coincident = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    assert_eq!(
        intersect_circle_circle(&first, &coincident),
        CurveCurveIntersection::Overlap(CurveOverlap::CoincidentCircles)
    );
    let concentric = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap();
    assert_eq!(
        intersect_circle_circle(&first, &concentric),
        CurveCurveIntersection::Empty
    );

    // Distinct planes: the unit sphere equator and the y-z great circle meet
    // at two poles.
    let xz_circle = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Y, 1.0).unwrap();
    let xy_circle = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap();
    match intersect_circle_circle(&xy_circle, &xz_circle) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in points {
                assert!(point.point.z.abs() <= 1e-9);
                assert!(point.point.y.abs() <= 1e-9);
                assert!((point.point.x.abs() - 1.0).abs() <= 1e-9);
            }
        }
        other => panic!("expected two points for non-coplanar circles, got {other:?}"),
    }
}

fn parabola_bezier() -> BezierCurve {
    BezierCurve::new(vec![
        point3(-1.0, 1.0, 0.0),
        point3(0.0, -1.0, 0.0),
        point3(1.0, 1.0, 0.0),
    ])
    .unwrap()
}

fn cubic_bezier() -> BezierCurve {
    // y = x^3 - x/4 with x linear from -1 to 1: three interior roots.
    BezierCurve::new(vec![
        point3(-1.0, -0.75, 0.0),
        point3(-1.0 / 3.0, 13.0 / 12.0, 0.0),
        point3(1.0 / 3.0, -13.0 / 12.0, 0.0),
        point3(1.0, 0.75, 0.0),
    ])
    .unwrap()
}

fn cubic_bspline() -> BSplineCurve {
    BSplineCurve::new(
        3,
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        vec![
            point3(-1.0, -0.75, 0.0),
            point3(-1.0 / 3.0, 13.0 / 12.0, 0.0),
            point3(1.0 / 3.0, -13.0 / 12.0, 0.0),
            point3(1.0, 0.75, 0.0),
        ],
    )
    .unwrap()
}

#[test]
fn line_spline_and_bezier_root_counts_include_tangencies() {
    let parabola = parabola_bezier();

    let tangent_line = Line::new(point3(-2.0, 0.0, 0.0), Direction3::X);
    match intersect_line_bezier(&tangent_line, &parabola) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1, "tangent line must give one root");
            assert_point_close(points[0].point, point3(0.0, 0.0, 0.0), 1e-8, "tangent root");
            assert!(points[0].residual <= LINEAR_TOLERANCE_MM);
        }
        other => panic!("expected tangent root, got {other:?}"),
    }

    let secant_line = Line::new(point3(-2.0, 0.5, 0.0), Direction3::X);
    match intersect_line_bezier(&secant_line, &parabola) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert!((point.point.y - 0.5).abs() <= 1e-8);
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two quadratic roots, got {other:?}"),
    }

    let miss_line = Line::new(point3(-2.0, -1.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_bezier(&miss_line, &parabola),
        CurveCurveIntersection::Empty
    );

    let cubic = cubic_bezier();
    let x_line = Line::new(point3(-2.0, 0.0, 0.0), Direction3::X);
    match intersect_line_bezier(&x_line, &cubic) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 3, "cubic has three real roots");
            let mut xs: Vec<f64> = points.iter().map(|point| point.point.x).collect();
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_close(xs[0], -0.5, 1e-8, "cubic root -0.5");
            assert_close(xs[1], 0.0, 1e-8, "cubic root 0");
            assert_close(xs[2], 0.5, 1e-8, "cubic root 0.5");
            for point in &points {
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected three cubic roots, got {other:?}"),
    }

    let spline = cubic_bspline();
    match intersect_line_bspline(&x_line, &spline) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 3, "bspline has three real roots");
        }
        other => panic!("expected three bspline roots, got {other:?}"),
    }

    // A straight control polygon lying on the line is an overlap.
    let collinear = BezierCurve::new(vec![
        point3(0.0, 0.0, 0.0),
        point3(1.0, 0.0, 0.0),
        point3(2.0, 0.0, 0.0),
    ])
    .unwrap();
    assert!(matches!(
        intersect_line_bezier(&tangent_line, &collinear),
        CurveCurveIntersection::Overlap(CurveOverlap::CurveOnCurve)
    ));
}

#[test]
fn circle_spline_root_counts_include_tangencies() {
    let parabola = parabola_bezier();
    let crossing_circle = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap();
    match intersect_circle_bezier(&crossing_circle, &parabola) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
                assert_point_close(
                    point.point,
                    point3(
                        point.point.x,
                        point.point.x * point.point.x,
                        0.0,
                    ),
                    1e-8,
                    "parabola point",
                );
            }
        }
        other => panic!("expected two circle-parabola roots, got {other:?}"),
    }

    let tangent_circle =
        Circle::new(point3(0.0, 0.25, 0.0), Direction3::Z, 0.25).unwrap();
    match intersect_circle_bezier(&tangent_circle, &parabola) {
        CurveCurveIntersection::Points(points) => {
            assert_eq!(points.len(), 1, "circle tangent at parabola vertex");
            assert_point_close(points[0].point, point3(0.0, 0.0, 0.0), 1e-7, "tangent");
            assert!(points[0].residual <= LINEAR_TOLERANCE_MM);
        }
        other => panic!("expected one tangent root, got {other:?}"),
    }

    let miss_circle =
        Circle::new(point3(0.0, -2.0, 0.0), Direction3::Z, 0.5).unwrap();
    assert_eq!(
        intersect_circle_bezier(&miss_circle, &parabola),
        CurveCurveIntersection::Empty
    );

    let spline = cubic_bspline();
    let radius = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 0.6).unwrap();
    match intersect_circle_bspline(&radius, &spline) {
        CurveCurveIntersection::Points(points) => {
            assert!(!points.is_empty());
            for point in &points {
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected bspline-circle roots, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// G5: curve–surface
// ---------------------------------------------------------------------------

#[test]
fn line_surface_intersections_match_closed_forms() {
    let plane = Plane::new(point3(0.0, 0.0, 2.0), Direction3::Z);
    let crossing = Line::new(point3(0.0, 0.0, 0.0), Direction3::Z);
    match intersect_line_plane(&crossing, &plane) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 0.0, 2.0), TABLE_TOL, "line plane");
            assert!(points[0].residual <= LINEAR_TOLERANCE_MM);
        }
        other => panic!("expected line-plane point, got {other:?}"),
    }
    let parallel = Line::new(point3(0.0, 0.0, 2.0), Direction3::X);
    assert!(matches!(
        intersect_line_plane(&parallel, &plane),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnPlane)
    ));
    let above = Line::new(point3(0.0, 0.0, 3.0), Direction3::X);
    assert_eq!(
        intersect_line_plane(&above, &plane),
        CurveSurfaceIntersection::Empty
    );

    let sphere = Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let through = Line::new(point3(-3.0, 0.0, 0.0), Direction3::X);
    match intersect_line_sphere(&through, &sphere) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            assert_point_close(points[0].point, point3(-2.0, 0.0, 0.0), TABLE_TOL, "sphere 0");
            assert_point_close(points[1].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "sphere 1");
        }
        other => panic!("expected two sphere points, got {other:?}"),
    }
    let tangent = Line::new(point3(-3.0, 2.0, 0.0), Direction3::X);
    match intersect_line_sphere(&tangent, &sphere) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 2.0, 0.0), TABLE_TOL, "sphere tangent");
        }
        other => panic!("expected sphere tangent, got {other:?}"),
    }
    let miss = Line::new(point3(-3.0, 3.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_sphere(&miss, &sphere),
        CurveSurfaceIntersection::Empty
    );

    let cylinder = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let secant = Line::new(point3(-5.0, 0.0, 0.0), Direction3::X);
    match intersect_line_cylinder(&secant, &cylinder) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            assert_point_close(points[0].point, point3(-2.0, 0.0, 0.0), TABLE_TOL, "cyl 0");
            assert_point_close(points[1].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "cyl 1");
        }
        other => panic!("expected two cylinder points, got {other:?}"),
    }
    let tangent = Line::new(point3(-5.0, 2.0, 0.0), Direction3::X);
    match intersect_line_cylinder(&tangent, &cylinder) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 2.0, 0.0), TABLE_TOL, "cyl tangent");
        }
        other => panic!("expected cylinder tangent, got {other:?}"),
    }
    let generator = Line::new(point3(2.0, 0.0, 0.0), Direction3::Z);
    assert!(matches!(
        intersect_line_cylinder(&generator, &cylinder),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnCylinder)
    ));
    let miss = Line::new(point3(-5.0, 3.0, 0.0), Direction3::X);
    assert_eq!(
        intersect_line_cylinder(&miss, &cylinder),
        CurveSurfaceIntersection::Empty
    );
}

#[test]
fn circle_surface_intersections_match_closed_forms() {
    let circle = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let plane = Plane::new(point3(1.0, 0.0, 0.0), Direction3::X);
    match intersect_circle_plane(&circle, &plane) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert_close(point.point.x, 1.0, TABLE_TOL, "circle plane x");
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two circle-plane points, got {other:?}"),
    }
    let tangent_plane = Plane::new(point3(2.0, 0.0, 0.0), Direction3::X);
    match intersect_circle_plane(&circle, &tangent_plane) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(2.0, 0.0, 0.0), TABLE_TOL, "circle tangent");
        }
        other => panic!("expected tangent plane point, got {other:?}"),
    }
    let coplanar_plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z);
    assert!(matches!(
        intersect_circle_plane(&circle, &coplanar_plane),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnPlane)
    ));
    let parallel_plane = Plane::new(point3(0.0, 0.0, 1.0), Direction3::Z);
    assert_eq!(
        intersect_circle_plane(&circle, &parallel_plane),
        CurveSurfaceIntersection::Empty
    );

    let sphere = Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let crossing = Circle::new(point3(0.0, 1.0, 0.0), Direction3::Z, 2.0).unwrap();
    match intersect_circle_sphere(&crossing, &sphere) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert_close(point.point.y, 0.5, TABLE_TOL, "circle sphere y");
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two circle-sphere points, got {other:?}"),
    }
    let on_sphere = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    // The concentric radius-2 circle lies on the radius-2 sphere.
    assert!(matches!(
        intersect_circle_sphere(&on_sphere, &sphere),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnSphere)
    ));
    let outer = Circle::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap();
    assert_eq!(
        intersect_circle_sphere(&outer, &sphere),
        CurveSurfaceIntersection::Empty
    );

    let cylinder = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let rim = Circle::new(point3(0.0, 0.0, 1.0), Direction3::Z, 2.0).unwrap();
    assert!(matches!(
        intersect_circle_cylinder(&rim, &cylinder),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnCylinder)
    ));

    // Circle tilted out of the cross-section plane.
    let tilted_plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::X);
    let tilted = Circle::with_x_axis(
        point3(0.0, 0.0, 0.0),
        Direction3::Y,
        Direction3::Z,
        2.0,
    )
    .unwrap();
    let tilted_points = intersect_circle_cylinder(&tilted, &cylinder);
    assert!(matches!(tilted_points, CurveSurfaceIntersection::Points(_)));
    // The tilted plane x = 0 contains the circle; its cylinder crossings
    // satisfy z^2 + y^2 = 4 with y = 0.
    let _ = tilted_plane;
    let crossing_circle = Circle::new(point3(0.0, 1.0, 0.0), Direction3::Z, 2.0).unwrap();
    match intersect_circle_cylinder(&crossing_circle, &cylinder) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 2);
            for point in &points {
                assert_close(point.point.y, 0.5, TABLE_TOL, "circle cylinder y");
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
            }
        }
        other => panic!("expected two circle-cylinder points, got {other:?}"),
    }
    let tangent_circle = Circle::new(point3(0.0, 1.0, 0.0), Direction3::Z, 1.0).unwrap();
    match intersect_circle_cylinder(&tangent_circle, &cylinder) {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), 1);
            assert_point_close(points[0].point, point3(0.0, 2.0, 0.0), 1e-7, "tangent rim");
        }
        other => panic!("expected one tangent circle-cylinder point, got {other:?}"),
    }
}

fn assert_curve_surface_residuals(result: &CurveSurfaceIntersection, expected: usize) {
    match result {
        CurveSurfaceIntersection::Points(points) => {
            assert_eq!(points.len(), expected);
            for point in points {
                assert!(point.residual <= LINEAR_TOLERANCE_MM);
                assert!(point.point.is_finite());
            }
        }
        other => panic!("expected {expected} points, got {other:?}"),
    }
}

#[test]
fn spline_surface_intersections_have_bounded_residuals() {
    let parabola = parabola_bezier();
    let plane = Plane::new(point3(0.0, 0.5, 0.0), Direction3::Y);
    assert_curve_surface_residuals(&intersect_curve_plane(&parabola, &plane), 2);

    let horizontal = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z);
    assert!(matches!(
        intersect_curve_plane(&parabola, &horizontal),
        CurveSurfaceIntersection::Overlap(CurveSurfaceOverlap::CurveOnPlane)
    ));

    let sphere = Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap();
    assert_curve_surface_residuals(&intersect_curve_sphere(&parabola, &sphere), 2);

    let cylinder = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap();
    assert_curve_surface_residuals(&intersect_curve_cylinder(&parabola, &cylinder), 2);
}

// ---------------------------------------------------------------------------
// G6.1: analytic surface–surface table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct LineSpec {
    point: Point3,
    direction: Vector3,
}

#[derive(Clone, Debug)]
struct CircleSpec {
    center: Point3,
    normal: Vector3,
    radius: f64,
}

#[derive(Clone, Debug)]
enum Expected {
    Empty,
    Overlap(SurfaceOverlap),
    Unsupported,
    Line(LineSpec),
    Lines(Vec<LineSpec>),
    TangentLine(LineSpec),
    Circle(CircleSpec),
    Circles(Vec<CircleSpec>),
    TangentCircle(CircleSpec),
    Ellipse {
        center: Point3,
        normal: Vector3,
        major_axis: Vector3,
        semi_major: f64,
        semi_minor: f64,
    },
    Parabola {
        vertex: Point3,
        normal: Vector3,
        axis: Vector3,
        focal_parameter: f64,
    },
    Hyperbola {
        center: Point3,
        normal: Vector3,
        transverse_axis: Vector3,
        semi_transverse: f64,
        semi_conjugate: f64,
    },
    TangentPoint(Point3),
    DegeneratePoint(Point3),
    DegenerateLines(Vec<LineSpec>),
}

fn line_spec(point: Point3, direction: Vector3) -> LineSpec {
    LineSpec { point, direction }
}

fn circle_spec(center: Point3, normal: Vector3, radius: f64) -> CircleSpec {
    CircleSpec {
        center,
        normal,
        radius,
    }
}

fn check_line(actual: &Line, spec: &LineSpec, label: &str) {
    assert_parallel(actual.direction.as_vector(), spec.direction, TABLE_TOL, &format!("{label}.dir"));
    let dir = direction(spec.direction).as_vector();
    let offset = spec.point - actual.origin;
    let perpendicular = offset - dir * offset.dot(dir);
    let distance = perpendicular.length();
    let scale = spec.point.to_vector().length().max(1.0);
    assert!(
        distance <= TABLE_TOL * scale,
        "{label}: expected point {:?} not on line origin {:?}, distance {distance:e}",
        spec.point,
        actual.origin
    );
}

fn check_lines(actual: &[Line], specs: &[LineSpec], label: &str) {
    assert_eq!(actual.len(), specs.len(), "{label}: line count");
    let mut used = vec![false; actual.len()];
    for spec in specs {
        let mut matched = false;
        for (index, line) in actual.iter().enumerate() {
            if used[index] {
                continue;
            }
            let dir = direction(spec.direction).as_vector();
            let dir_ok = line
                .direction
                .as_vector()
                .cross(dir)
                .length()
                <= TABLE_TOL;
            let offset = spec.point - line.origin;
            let distance = (offset - line.direction.as_vector() * offset.dot(line.direction.as_vector()))
                .length();
            let scale = spec.point.to_vector().length().max(1.0);
            if dir_ok && distance <= TABLE_TOL * scale {
                used[index] = true;
                matched = true;
                break;
            }
        }
        assert!(matched, "{label}: no actual line matches {spec:?}");
    }
}

fn check_circle(actual: &Circle, spec: &CircleSpec, label: &str) {
    assert_point_close(actual.center, spec.center, TABLE_TOL, &format!("{label}.center"));
    assert_parallel(actual.normal.as_vector(), spec.normal, TABLE_TOL, &format!("{label}.normal"));
    assert_close(actual.radius, spec.radius, TABLE_TOL, &format!("{label}.radius"));
}

fn check_circles(actual: &[Circle], specs: &[CircleSpec], label: &str) {
    assert_eq!(actual.len(), specs.len(), "{label}: circle count");
    let mut used = vec![false; actual.len()];
    for spec in specs {
        let mut matched = false;
        for (index, circle) in actual.iter().enumerate() {
            if used[index] {
                continue;
            }
            let center_ok = circle.center.distance(spec.center)
                <= TABLE_TOL * spec.center.to_vector().length().max(1.0);
            let normal_ok = circle
                .normal
                .as_vector()
                .cross(direction(spec.normal).as_vector())
                .length()
                <= TABLE_TOL;
            let radius_ok = (circle.radius - spec.radius).abs()
                <= TABLE_TOL * spec.radius.abs().max(1.0);
            if center_ok && normal_ok && radius_ok {
                used[index] = true;
                matched = true;
                break;
            }
        }
        assert!(matched, "{label}: no actual circle matches {spec:?}");
    }
}

fn curve_kind(curve: &AnalyticCurve) -> &'static str {
    match curve {
        AnalyticCurve::Line(_) => "line",
        AnalyticCurve::Circle(_) => "circle",
        AnalyticCurve::Ellipse(_) => "ellipse",
        AnalyticCurve::Parabola(_) => "parabola",
        AnalyticCurve::Hyperbola(_) => "hyperbola",
    }
}

fn result_signature(result: &SurfaceSurfaceIntersection) -> String {
    match result {
        SurfaceSurfaceIntersection::Empty => "empty".to_string(),
        SurfaceSurfaceIntersection::Curve(curve) => {
            format!("curve:{}", curve_kind(curve))
        }
        SurfaceSurfaceIntersection::Curves(curves) => {
            let kinds: Vec<_> = curves.iter().map(curve_kind).collect();
            format!("curves:{}", kinds.join("+"))
        }
        SurfaceSurfaceIntersection::TangentCurve(curve) => {
            format!("tangent:{}", curve_kind(curve))
        }
        SurfaceSurfaceIntersection::TangentPoint(_) => "tangent_point".to_string(),
        SurfaceSurfaceIntersection::Overlap(overlap) => format!("overlap:{overlap:?}"),
        SurfaceSurfaceIntersection::DegeneratePoint(_) => "degenerate_point".to_string(),
        SurfaceSurfaceIntersection::DegenerateLines(lines) => {
            format!("degenerate_lines:{}", lines.len())
        }
        SurfaceSurfaceIntersection::Unsupported => "unsupported".to_string(),
    }
}

fn check_expected(result: &SurfaceSurfaceIntersection, expected: &Expected, label: &str) {
    match (result, expected) {
        (SurfaceSurfaceIntersection::Empty, Expected::Empty) => {}
        (SurfaceSurfaceIntersection::Unsupported, Expected::Unsupported) => {}
        (
            SurfaceSurfaceIntersection::Overlap(actual),
            Expected::Overlap(expected_overlap),
        ) => assert_eq!(actual, expected_overlap, "{label}: overlap variant"),
        (SurfaceSurfaceIntersection::Curve(AnalyticCurve::Line(actual)), Expected::Line(spec)) => {
            check_line(actual, spec, label)
        }
        (
            SurfaceSurfaceIntersection::Curves(curves),
            Expected::Lines(specs),
        ) => {
            let lines: Vec<Line> = curves
                .iter()
                .map(|curve| match curve {
                    AnalyticCurve::Line(line) => *line,
                    other => panic!("{label}: expected lines, got {other:?}"),
                })
                .collect();
            check_lines(&lines, specs, label);
        }
        (
            SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Line(actual)),
            Expected::TangentLine(spec),
        ) => check_line(actual, spec, label),
        (
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Circle(actual)),
            Expected::Circle(spec),
        ) => check_circle(actual, spec, label),
        (
            SurfaceSurfaceIntersection::Curves(curves),
            Expected::Circles(specs),
        ) => {
            let circles: Vec<Circle> = curves
                .iter()
                .map(|curve| match curve {
                    AnalyticCurve::Circle(circle) => *circle,
                    other => panic!("{label}: expected circles, got {other:?}"),
                })
                .collect();
            check_circles(&circles, specs, label);
        }
        (
            SurfaceSurfaceIntersection::TangentCurve(AnalyticCurve::Circle(actual)),
            Expected::TangentCircle(spec),
        ) => check_circle(actual, spec, label),
        (
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Ellipse(actual)),
            Expected::Ellipse {
                center,
                normal,
                major_axis,
                semi_major,
                semi_minor,
            },
        ) => {
            assert_point_close(actual.center, *center, TABLE_TOL, &format!("{label}.center"));
            assert_parallel(actual.normal.as_vector(), *normal, TABLE_TOL, &format!("{label}.normal"));
            assert_unit(actual.x_axis, label);
            assert_parallel(actual.x_axis.as_vector(), *major_axis, TABLE_TOL, &format!("{label}.major"));
            assert_close(actual.semi_major, *semi_major, TABLE_TOL, &format!("{label}.a"));
            assert_close(actual.semi_minor, *semi_minor, TABLE_TOL, &format!("{label}.b"));
        }
        (
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Parabola(actual)),
            Expected::Parabola {
                vertex,
                normal,
                axis,
                focal_parameter,
            },
        ) => {
            assert_point_close(actual.vertex, *vertex, TABLE_TOL, &format!("{label}.vertex"));
            assert_parallel(actual.normal.as_vector(), *normal, TABLE_TOL, &format!("{label}.normal"));
            assert_parallel(actual.axis.as_vector(), *axis, TABLE_TOL, &format!("{label}.axis"));
            assert_close(actual.focal_parameter, *focal_parameter, TABLE_TOL, &format!("{label}.focal"));
        }
        (
            SurfaceSurfaceIntersection::Curve(AnalyticCurve::Hyperbola(actual)),
            Expected::Hyperbola {
                center,
                normal,
                transverse_axis,
                semi_transverse,
                semi_conjugate,
            },
        ) => {
            assert_point_close(actual.center, *center, TABLE_TOL, &format!("{label}.center"));
            assert_parallel(actual.normal.as_vector(), *normal, TABLE_TOL, &format!("{label}.normal"));
            assert_parallel(actual.x_axis.as_vector(), *transverse_axis, TABLE_TOL, &format!("{label}.axis"));
            assert_close(actual.semi_transverse, *semi_transverse, TABLE_TOL, &format!("{label}.a"));
            assert_close(actual.semi_conjugate, *semi_conjugate, TABLE_TOL, &format!("{label}.b"));
        }
        (
            SurfaceSurfaceIntersection::TangentPoint(actual),
            Expected::TangentPoint(expected_point),
        ) => assert_point_close(*actual, *expected_point, TABLE_TOL, &format!("{label}.point")),
        (
            SurfaceSurfaceIntersection::DegeneratePoint(actual),
            Expected::DegeneratePoint(expected_point),
        ) => assert_point_close(*actual, *expected_point, TABLE_TOL, &format!("{label}.point")),
        (
            SurfaceSurfaceIntersection::DegenerateLines(lines),
            Expected::DegenerateLines(specs),
        ) => check_lines(lines, specs, label),
        (actual, expected) => panic!(
            "{label}: result signature {} does not match expected {expected:?}",
            result_signature(actual)
        ),
    }
}

#[test]
fn analytic_surface_surface_table_matches_closed_forms() {
    let xy_plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z);
    let xz_plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Y);
    let yz_plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::X);
    let oblique_plane = Plane::new(
        point3(0.5, 0.5, 0.0),
        direction(vec3(1.0, 1.0, 0.0)),
    );
    let parallel_plane = Plane::new(point3(0.0, 0.0, 1.0), Direction3::Z);
    let coincident_plane = Plane::new(point3(2.0, -3.0, 0.0), Direction3::Z);
    let z_plane = |z: f64| Plane::new(point3(0.0, 0.0, z), Direction3::Z);
    let x_plane = |x: f64| Plane::new(point3(x, 0.0, 0.0), Direction3::X);

    let cylinder_z = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();

    let sphere_origin = Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();

    let cone45 = Cone::new(point3(0.0, 0.0, 0.0), Direction3::Z, PI / 4.0).unwrap();
    let cone30 = Cone::new(point3(0.0, 0.0, 0.0), Direction3::Z, PI / 6.0).unwrap();
    let cone60 = Cone::new(point3(0.0, 0.0, 0.0), Direction3::Z, PI / 3.0).unwrap();

    let s = FRAC_1_SQRT_2;
    let sqrt3 = 3.0_f64.sqrt();
    let sqrt5 = 5.0_f64.sqrt();
    let sqrt13 = 13.0_f64.sqrt();

    let entries: Vec<(&str, AnalyticSurface, AnalyticSurface, Expected)> = vec![
        // Plane-plane (6)
        (
            "perp planes z=0, x=0",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Plane(yz_plane),
            Expected::Line(line_spec(point3(0.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0))),
        ),
        (
            "perp planes z=0, y=0",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Plane(xz_plane),
            Expected::Line(line_spec(point3(0.0, 0.0, 0.0), vec3(1.0, 0.0, 0.0))),
        ),
        (
            "perp planes x=0, y=0",
            AnalyticSurface::Plane(yz_plane),
            AnalyticSurface::Plane(xz_plane),
            Expected::Line(line_spec(point3(0.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0))),
        ),
        (
            "oblique planes",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Plane(oblique_plane),
            Expected::Line(line_spec(
                point3(0.5, 0.5, 0.0),
                vec3(-1.0, 1.0, 0.0),
            )),
        ),
        (
            "parallel planes",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Plane(parallel_plane),
            Expected::Empty,
        ),
        (
            "coincident planes",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Plane(coincident_plane),
            Expected::Overlap(SurfaceOverlap::CoincidentPlanes),
        ),
        // Plane-cylinder (10)
        (
            "plane perpendicular above cylinder",
            AnalyticSurface::Plane(z_plane(3.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 3.0), vec3(0.0, 0.0, 1.0), 2.0)),
        ),
        (
            "plane perpendicular below cylinder",
            AnalyticSurface::Plane(Plane::new(point3(0.0, 0.0, -1.0), direction(vec3(0.0, 0.0, -1.0)))),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Circle(circle_spec(point3(0.0, 0.0, -1.0), vec3(0.0, 0.0, -1.0), 2.0)),
        ),
        (
            "plane oblique cylinder ellipse 45",
            AnalyticSurface::Plane(Plane::new(
                point3(0.0, 0.0, 4.0),
                direction(vec3(1.0, 0.0, 1.0)),
            )),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Ellipse {
                center: point3(0.0, 0.0, 4.0),
                normal: vec3(1.0, 0.0, 1.0),
                major_axis: vec3(-1.0, 0.0, 1.0),
                semi_major: 2.0 * SQRT_2,
                semi_minor: 2.0,
            },
        ),
        (
            "plane oblique cylinder ellipse steep",
            AnalyticSurface::Plane(Plane::new(
                point3(0.0, 0.0, 0.0),
                direction(vec3(1.0, 0.0, 2.0)),
            )),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Ellipse {
                center: point3(0.0, 0.0, 0.0),
                normal: vec3(1.0, 0.0, 2.0),
                major_axis: vec3(-2.0, 0.0, 1.0),
                semi_major: sqrt5,
                semi_minor: 2.0,
            },
        ),
        (
            "plane parallel tangent +x",
            AnalyticSurface::Plane(x_plane(2.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::TangentLine(line_spec(point3(2.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0))),
        ),
        (
            "plane parallel tangent -x",
            AnalyticSurface::Plane(x_plane(-2.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::TangentLine(line_spec(point3(-2.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0))),
        ),
        (
            "plane parallel secant +x",
            AnalyticSurface::Plane(x_plane(1.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Lines(vec![
                line_spec(point3(1.0, sqrt3, 0.0), vec3(0.0, 0.0, 1.0)),
                line_spec(point3(1.0, -sqrt3, 0.0), vec3(0.0, 0.0, 1.0)),
            ]),
        ),
        (
            "plane parallel secant -x",
            AnalyticSurface::Plane(x_plane(-1.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Lines(vec![
                line_spec(point3(-1.0, sqrt3, 0.0), vec3(0.0, 0.0, 1.0)),
                line_spec(point3(-1.0, -sqrt3, 0.0), vec3(0.0, 0.0, 1.0)),
            ]),
        ),
        (
            "plane through cylinder axis",
            AnalyticSurface::Plane(yz_plane),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Lines(vec![
                line_spec(point3(0.0, 2.0, 0.0), vec3(0.0, 0.0, 1.0)),
                line_spec(point3(0.0, -2.0, 0.0), vec3(0.0, 0.0, 1.0)),
            ]),
        ),
        (
            "plane parallel outside cylinder",
            AnalyticSurface::Plane(x_plane(3.0)),
            AnalyticSurface::Cylinder(cylinder_z),
            Expected::Empty,
        ),
        // Plane-sphere (5)
        (
            "plane cuts sphere",
            AnalyticSurface::Plane(z_plane(1.0)),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 1.0), vec3(0.0, 0.0, 1.0), sqrt3)),
        ),
        (
            "plane through sphere center",
            AnalyticSurface::Plane(yz_plane),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 0.0), vec3(1.0, 0.0, 0.0), 2.0)),
        ),
        (
            "plane tangent to sphere",
            AnalyticSurface::Plane(z_plane(2.0)),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::TangentPoint(point3(0.0, 0.0, 2.0)),
        ),
        (
            "plane misses sphere",
            AnalyticSurface::Plane(z_plane(3.0)),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::Empty,
        ),
        (
            "oblique plane cuts sphere",
            AnalyticSurface::Plane(Plane::new(
                point3(0.5, 0.5, 0.5),
                direction(vec3(1.0, 1.0, 1.0)),
            )),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::Circle(circle_spec(
                point3(0.5, 0.5, 0.5),
                vec3(1.0, 1.0, 1.0),
                sqrt13 / 2.0,
            )),
        ),
        // Plane-cone (9)
        (
            "plane perpendicular cone circle",
            AnalyticSurface::Plane(z_plane(2.0)),
            AnalyticSurface::Cone(cone45),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0), 2.0)),
        ),
        (
            "plane through apex perpendicular",
            AnalyticSurface::Plane(xy_plane),
            AnalyticSurface::Cone(cone45),
            Expected::DegeneratePoint(point3(0.0, 0.0, 0.0)),
        ),
        (
            "plane below apex empty",
            AnalyticSurface::Plane(z_plane(-1.0)),
            AnalyticSurface::Cone(cone45),
            Expected::Empty,
        ),
        (
            "plane oblique cone ellipse",
            AnalyticSurface::Plane(Plane::new(
                point3(0.0, 0.0, 3.0),
                direction(vec3(0.5, 0.0, 1.0)),
            )),
            AnalyticSurface::Cone(cone45),
            Expected::Ellipse {
                center: point3(-2.0, 0.0, 4.0),
                normal: vec3(0.5, 0.0, 1.0),
                major_axis: vec3(2.0, 0.0, -1.0),
                semi_major: 2.0 * sqrt5,
                semi_minor: 2.0 * sqrt3,
            },
        ),
        (
            "plane through cone axis two generators",
            AnalyticSurface::Plane(xz_plane),
            AnalyticSurface::Cone(cone45),
            Expected::DegenerateLines(vec![
                line_spec(point3(0.0, 0.0, 0.0), vec3(1.0, 0.0, 1.0)),
                line_spec(point3(0.0, 0.0, 0.0), vec3(-1.0, 0.0, 1.0)),
            ]),
        ),
        (
            "plane tangent along generator",
            AnalyticSurface::Plane(Plane::new(
                point3(0.0, 0.0, 0.0),
                direction(vec3(1.0, 0.0, -1.0)),
            )),
            AnalyticSurface::Cone(cone45),
            Expected::TangentLine(line_spec(point3(0.0, 0.0, 0.0), vec3(1.0, 0.0, 1.0))),
        ),
        (
            "plane parallel generator parabola",
            AnalyticSurface::Plane(Plane::new(
                point3(-1.0, 0.0, 0.0),
                direction(vec3(1.0, 0.0, -1.0)),
            )),
            AnalyticSurface::Cone(cone45),
            Expected::Parabola {
                vertex: point3(-0.5, 0.0, 0.5),
                normal: vec3(1.0, 0.0, -1.0),
                axis: vec3(1.0, 0.0, 1.0),
                focal_parameter: SQRT_2 / 4.0,
            },
        ),
        (
            "plane x=1 cone hyperbola",
            AnalyticSurface::Plane(x_plane(1.0)),
            AnalyticSurface::Cone(cone45),
            Expected::Hyperbola {
                center: point3(1.0, 0.0, 0.0),
                normal: vec3(1.0, 0.0, 0.0),
                transverse_axis: vec3(0.0, 0.0, 1.0),
                semi_transverse: 1.0,
                semi_conjugate: 1.0,
            },
        ),
        (
            "plane x=2 cone hyperbola",
            AnalyticSurface::Plane(x_plane(2.0)),
            AnalyticSurface::Cone(cone45),
            Expected::Hyperbola {
                center: point3(2.0, 0.0, 0.0),
                normal: vec3(1.0, 0.0, 0.0),
                transverse_axis: vec3(0.0, 0.0, 1.0),
                semi_transverse: 2.0,
                semi_conjugate: 2.0,
            },
        ),
        // Sphere-sphere (6)
        (
            "intersecting spheres",
            AnalyticSurface::Sphere(sphere_origin),
            AnalyticSurface::Sphere(
                Sphere::new(point3(2.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::Circle(circle_spec(point3(1.0, 0.0, 0.0), vec3(1.0, 0.0, 0.0), sqrt3)),
        ),
        (
            "external tangent spheres",
            AnalyticSurface::Sphere(sphere_origin),
            AnalyticSurface::Sphere(
                Sphere::new(point3(4.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::TangentPoint(point3(2.0, 0.0, 0.0)),
        ),
        (
            "internal tangent spheres",
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            AnalyticSurface::Sphere(
                Sphere::new(point3(2.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap(),
            ),
            Expected::TangentPoint(point3(3.0, 0.0, 0.0)),
        ),
        (
            "disjoint spheres",
            AnalyticSurface::Sphere(sphere_origin),
            AnalyticSurface::Sphere(
                Sphere::new(point3(5.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "concentric spheres",
            AnalyticSurface::Sphere(sphere_origin),
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "coincident spheres",
            AnalyticSurface::Sphere(sphere_origin),
            AnalyticSurface::Sphere(sphere_origin),
            Expected::Overlap(SurfaceOverlap::CoincidentSpheres),
        ),
        // Parallel cylinders (7)
        (
            "parallel cylinders secant",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 2.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::Lines(vec![
                line_spec(point3(sqrt3, 1.0, 0.0), vec3(0.0, 0.0, 1.0)),
                line_spec(point3(-sqrt3, 1.0, 0.0), vec3(0.0, 0.0, 1.0)),
            ]),
        ),
        (
            "parallel cylinders external tangent",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 4.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::TangentLine(line_spec(point3(0.0, 2.0, 0.0), vec3(0.0, 0.0, 1.0))),
        ),
        (
            "parallel cylinders internal tangent",
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 4.0).unwrap(),
            ),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 2.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::TangentLine(line_spec(point3(0.0, 4.0, 0.0), vec3(0.0, 0.0, 1.0))),
        ),
        (
            "parallel cylinders disjoint",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 5.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "coaxial equal cylinders overlap",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 5.0), Direction3::Z, 2.0).unwrap(),
            ),
            Expected::Overlap(SurfaceOverlap::CoincidentCylinders),
        ),
        (
            "coaxial different cylinders empty",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "non-parallel cylinders unsupported",
            AnalyticSurface::Cylinder(cylinder_z),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::X, 2.0).unwrap(),
            ),
            Expected::Unsupported,
        ),
        // Coaxial cylinder-cone (3)
        (
            "coaxial cylinder cone",
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap(),
            ),
            AnalyticSurface::Cone(cone45),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0), 2.0)),
        ),
        (
            "coaxial cylinder cone reversed",
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap(),
            ),
            AnalyticSurface::Cone(
                Cone::new(point3(0.0, 0.0, 3.0), direction(vec3(0.0, 0.0, -1.0)), PI / 4.0)
                    .unwrap(),
            ),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0), 1.0)),
        ),
        (
            "coaxial cylinder steep cone",
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 1.0).unwrap(),
            ),
            AnalyticSurface::Cone(cone60),
            Expected::Circle(circle_spec(
                point3(0.0, 0.0, 1.0 / 3.0_f64.sqrt()),
                vec3(0.0, 0.0, 1.0),
                1.0,
            )),
        ),
        // Coaxial sphere-cylinder (4)
        (
            "coaxial sphere cylinder two circles",
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 5.0).unwrap(),
            ),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::Circles(vec![
                circle_spec(point3(0.0, 0.0, 4.0), vec3(0.0, 0.0, 1.0), 3.0),
                circle_spec(point3(0.0, 0.0, -4.0), vec3(0.0, 0.0, 1.0), 3.0),
            ]),
        ),
        (
            "coaxial sphere cylinder offset center",
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 2.0), Direction3::Z, 5.0).unwrap(),
            ),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::Circles(vec![
                circle_spec(point3(0.0, 0.0, 6.0), vec3(0.0, 0.0, 1.0), 3.0),
                circle_spec(point3(0.0, 0.0, -2.0), vec3(0.0, 0.0, 1.0), 3.0),
            ]),
        ),
        (
            "coaxial sphere cylinder tangent",
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::TangentCircle(circle_spec(
                point3(0.0, 0.0, 0.0),
                vec3(0.0, 0.0, 1.0),
                3.0,
            )),
        ),
        (
            "coaxial sphere cylinder empty",
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 0.0), Direction3::Z, 3.0).unwrap(),
            ),
            AnalyticSurface::Cylinder(
                Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 4.0).unwrap(),
            ),
            Expected::Empty,
        ),
        // Coaxial cone-sphere (4)
        (
            "coaxial cone sphere two circles",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 4.0), Direction3::Z, 3.0).unwrap(),
            ),
            Expected::Circles(vec![
                circle_spec(
                    point3(0.0, 0.0, 2.0 + FRAC_1_SQRT_2),
                    vec3(0.0, 0.0, 1.0),
                    2.0 + FRAC_1_SQRT_2,
                ),
                circle_spec(
                    point3(0.0, 0.0, 2.0 - FRAC_1_SQRT_2),
                    vec3(0.0, 0.0, 1.0),
                    2.0 - FRAC_1_SQRT_2,
                ),
            ]),
        ),
        (
            "coaxial cone sphere tangent circle",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 4.0), Direction3::Z, 4.0 * s).unwrap(),
            ),
            Expected::TangentCircle(circle_spec(
                point3(0.0, 0.0, 2.0),
                vec3(0.0, 0.0, 1.0),
                2.0,
            )),
        ),
        (
            "coaxial cone sphere empty",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, 4.0), Direction3::Z, 1.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "coaxial cone sphere below empty",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Sphere(
                Sphere::new(point3(0.0, 0.0, -4.0), Direction3::Z, 1.0).unwrap(),
            ),
            Expected::Empty,
        ),
        // Coaxial cone-cone (6)
        (
            "coaxial identical cones overlap",
            AnalyticSurface::Cone(cone30),
            AnalyticSurface::Cone(cone30),
            Expected::Overlap(SurfaceOverlap::CoincidentCones),
        ),
        (
            "coaxial same apex different angles point",
            AnalyticSurface::Cone(cone30),
            AnalyticSurface::Cone(cone45),
            Expected::DegeneratePoint(point3(0.0, 0.0, 0.0)),
        ),
        (
            "coaxial opposite cones circle",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Cone(
                Cone::new(point3(0.0, 0.0, 4.0), direction(vec3(0.0, 0.0, -1.0)), PI / 4.0)
                    .unwrap(),
            ),
            Expected::Circle(circle_spec(point3(0.0, 0.0, 2.0), vec3(0.0, 0.0, 1.0), 2.0)),
        ),
        (
            "coaxial opposite cones different angles",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Cone(
                Cone::new(point3(0.0, 0.0, 4.0), direction(vec3(0.0, 0.0, -1.0)), PI / 6.0)
                    .unwrap(),
            ),
            Expected::Circle({
                let z = 4.0 / (sqrt3 + 1.0);
                circle_spec(point3(0.0, 0.0, z), vec3(0.0, 0.0, 1.0), z)
            }),
        ),
        (
            "coaxial same direction shifted cones empty",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Cone(
                Cone::new(point3(0.0, 0.0, 2.0), Direction3::Z, PI / 4.0).unwrap(),
            ),
            Expected::Empty,
        ),
        (
            "coaxial opposite nappes same apex point",
            AnalyticSurface::Cone(cone45),
            AnalyticSurface::Cone(
                Cone::new(point3(0.0, 0.0, 0.0), direction(vec3(0.0, 0.0, -1.0)), PI / 4.0)
                    .unwrap(),
            ),
            Expected::DegeneratePoint(point3(0.0, 0.0, 0.0)),
        ),
    ];

    assert!(
        entries.len() >= 40,
        "G6.1 table must have at least 40 configurations, has {}",
        entries.len()
    );

    for (label, first, second, expected) in &entries {
        let result = intersect_surfaces(first, second);
        check_expected(&result, expected, label);
        let signature = result_signature(&result);
        for motion in rigid_motions() {
            let moved_first = transform_surface(first, &motion);
            let moved_second = transform_surface(second, &motion);
            let moved_result = intersect_surfaces(&moved_first, &moved_second);
            assert_eq!(
                result_signature(&moved_result),
                signature,
                "{label}: rigid motion changed the intersection type"
            );
            assert_result_finite(&moved_result, label);
        }
    }
}

fn transform_surface(surface: &AnalyticSurface, transform: &Transform3) -> AnalyticSurface {
    match *surface {
        AnalyticSurface::Plane(plane) => {
            AnalyticSurface::Plane(plane.transformed(transform))
        }
        AnalyticSurface::Cylinder(cylinder) => {
            AnalyticSurface::Cylinder(cylinder.transformed(transform))
        }
        AnalyticSurface::Cone(cone) => AnalyticSurface::Cone(cone.transformed(transform)),
        AnalyticSurface::Sphere(sphere) => {
            AnalyticSurface::Sphere(sphere.transformed(transform))
        }
    }
}

fn assert_result_finite(result: &SurfaceSurfaceIntersection, label: &str) {
    let check_point = |point: Point3| {
        assert!(point.is_finite(), "{label}: non-finite point after rigid motion");
    };
    let check_line = |line: &Line| {
        check_point(line.origin);
        assert!(line.direction.as_vector().is_finite(), "{label}: non-finite line");
    };
    let check_circle = |circle: &Circle| {
        check_point(circle.center);
        assert!(circle.radius.is_finite() && circle.radius >= 0.0, "{label}: bad radius");
    };
    match result {
        SurfaceSurfaceIntersection::Empty
        | SurfaceSurfaceIntersection::Overlap(_)
        | SurfaceSurfaceIntersection::Unsupported => {}
        SurfaceSurfaceIntersection::Curve(curve)
        | SurfaceSurfaceIntersection::TangentCurve(curve) => match curve {
            AnalyticCurve::Line(line) => check_line(line),
            AnalyticCurve::Circle(circle) => check_circle(circle),
            AnalyticCurve::Ellipse(ellipse) => {
                check_point(ellipse.center);
                assert!(ellipse.semi_major.is_finite() && ellipse.semi_minor.is_finite());
            }
            AnalyticCurve::Parabola(parabola) => {
                check_point(parabola.vertex);
                assert!(parabola.focal_parameter.is_finite());
            }
            AnalyticCurve::Hyperbola(hyperbola) => {
                check_point(hyperbola.center);
                assert!(hyperbola.semi_transverse.is_finite());
            }
        },
        SurfaceSurfaceIntersection::Curves(curves) => {
            for curve in curves {
                match curve {
                    AnalyticCurve::Line(line) => check_line(line),
                    AnalyticCurve::Circle(circle) => check_circle(circle),
                    AnalyticCurve::Ellipse(ellipse) => check_point(ellipse.center),
                    AnalyticCurve::Parabola(parabola) => check_point(parabola.vertex),
                    AnalyticCurve::Hyperbola(hyperbola) => check_point(hyperbola.center),
                }
            }
        }
        SurfaceSurfaceIntersection::TangentPoint(point)
        | SurfaceSurfaceIntersection::DegeneratePoint(point) => check_point(*point),
        SurfaceSurfaceIntersection::DegenerateLines(lines) => {
            for line in lines {
                check_line(line);
            }
        }
    }
}

// Keep tolerance constants exercised in this test file.
#[test]
fn intersection_constants_are_sane() {
    assert!(LINEAR_TOLERANCE_MM > 0.0);
    assert!(CONFUSION_TOLERANCE_MM > 0.0);
    assert!(TAU >= 2.0 * PI);
}


// ---------------------------------------------------------------------------
// G6.2, G6.3, G6.4: General surface–surface intersection tests
// ---------------------------------------------------------------------------

fn verify_branch_accuracy<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    branch: &SurfaceIntersectionBranch,
    label: &str,
) {
    let samples = 200usize;
    let (t0, t1) = branch.curve.domain();
    let (p1_0, p1_1) = branch.pcurve_first.domain();
    let (p2_0, p2_1) = branch.pcurve_second.domain();

    for i in 0..samples {
        let s = i as f64 / (samples - 1) as f64;
        let t = t0 + (t1 - t0) * s;
        let p = branch.curve.eval(t);
        assert!(p.is_finite(), "{label}: non-finite curve point at sample {i}");

        let cp1 = closest_point_on_surface(first, p).expect("closest on first");
        assert!(
            cp1.distance <= LINEAR_TOLERANCE_MM,
            "{label}: sample {i} dist to first = {:e} > {:e}",
            cp1.distance,
            LINEAR_TOLERANCE_MM
        );
        let cp2 = closest_point_on_surface(second, p).expect("closest on second");
        assert!(
            cp2.distance <= LINEAR_TOLERANCE_MM,
            "{label}: sample {i} dist to second = {:e} > {:e}",
            cp2.distance,
            LINEAR_TOLERANCE_MM
        );

        let uv1 = branch.pcurve_first.eval(p1_0 + (p1_1 - p1_0) * s);
        let q1 = first.eval(uv1.x, uv1.y);
        assert!(
            q1.distance(p) <= LINEAR_TOLERANCE_MM,
            "{label}: sample {i} pcurve_first deviation = {:e}",
            q1.distance(p)
        );
        let uv2 = branch.pcurve_second.eval(p2_0 + (p2_1 - p2_0) * s);
        let q2 = second.eval(uv2.x, uv2.y);
        assert!(
            q2.distance(p) <= LINEAR_TOLERANCE_MM,
            "{label}: sample {i} pcurve_second deviation = {:e}",
            q2.distance(p)
        );
    }

    let start = branch.curve.eval(t0);
    let end = branch.curve.eval(t1);
    if branch.is_closed {
        assert!(
            start.distance(end) <= LINEAR_TOLERANCE_MM * 10.0,
            "{label}: closed loop start-end gap = {:e}",
            start.distance(end)
        );
    }
}

fn verify_endpoint_on_boundary_or_singular<S1: Surface, S2: Surface>(
    first: &S1,
    second: &S2,
    branch: &SurfaceIntersectionBranch,
    label: &str,
) {
    if branch.is_closed {
        return;
    }
    let ((u1_0, u1_1), (v1_0, v1_1)) = first.domain();
    let ((u2_0, u2_1), (v2_0, v2_1)) = second.domain();
    let (p1_0, p1_1) = branch.pcurve_first.domain();
    let (p2_0, p2_1) = branch.pcurve_second.domain();
    let tol = 1e-4;

    for (end_idx, (s1, s2)) in [(p1_0, p2_0), (p1_1, p2_1)].iter().enumerate() {
        let uv1 = branch.pcurve_first.eval(*s1);
        let uv2 = branch.pcurve_second.eval(*s2);
        let on_b1 = (u1_0.is_finite() && (uv1.x - u1_0).abs() <= tol)
            || (u1_1.is_finite() && (uv1.x - u1_1).abs() <= tol)
            || (v1_0.is_finite() && (uv1.y - v1_0).abs() <= tol)
            || (v1_1.is_finite() && (uv1.y - v1_1).abs() <= tol);
        let on_b2 = (u2_0.is_finite() && (uv2.x - u2_0).abs() <= tol)
            || (u2_1.is_finite() && (uv2.x - u2_1).abs() <= tol)
            || (v2_0.is_finite() && (uv2.y - v2_0).abs() <= tol)
            || (v2_1.is_finite() && (uv2.y - v2_1).abs() <= tol);
        let is_singular = match (first.normal(uv1.x, uv1.y), second.normal(uv2.x, uv2.y)) {
            (Some(n1), Some(n2)) => n1.cross(n2).length() <= 1e-3,
            _ => true,
        };
        assert!(
            on_b1 || on_b2 || is_singular,
            "{label}: endpoint {end_idx} not on boundary or singular point: uv1={uv1:?} uv2={uv2:?}"
        );
    }
}

fn saddle_nurbs() -> NurbsSurface {
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let mut grid = Vec::with_capacity(3);
    for i in 0..3 {
        let mut row = Vec::with_capacity(3);
        let x = -2.0 + 2.0 * i as f64;
        for j in 0..3 {
            let y = -2.0 + 2.0 * j as f64;
            let z = 0.25 * (x * x - y * y);
            row.push(point3(x, y, z));
        }
        grid.push(row);
    }
    NurbsSurface::new(2, 2, knots.clone(), knots, grid).unwrap()
}

fn bump_nurbs() -> NurbsSurface {
    // 5x5 cubic B-spline surface on [-2, 2] x [-2, 2]:
    // boundary sits at z = -0.3, center control point lifts to z = +1.5,
    // so z = 0 intersects the bump in an interior closed loop.
    let knots = vec![0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0];
    let zs = [
        [-0.3, -0.3, -0.3, -0.3, -0.3],
        [-0.3, -0.2, -0.1, -0.2, -0.3],
        [-0.3, -0.1,  1.5, -0.1, -0.3],
        [-0.3, -0.2, -0.1, -0.2, -0.3],
        [-0.3, -0.3, -0.3, -0.3, -0.3],
    ];
    let mut grid = Vec::with_capacity(5);
    for i in 0..5 {
        let x = -2.0 + 1.0 * i as f64;
        let mut row = Vec::with_capacity(5);
        for j in 0..5 {
            let y = -2.0 + 1.0 * j as f64;
            row.push(point3(x, y, zs[i][j]));
        }
        grid.push(row);
    }
    NurbsSurface::new(3, 3, knots.clone(), knots, grid).unwrap()
}

#[test]
fn g6_2_general_marching_nurbs_extrusion_revolution_offset() {
    let saddle = saddle_nurbs();
    let plane = Plane::new(point3(0.0, 0.0, 0.2), Direction3::Z);

    let profile = BSplineCurve::new(
        2,
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        vec![point3(-2.0, -1.0, -1.0), point3(0.0, 1.0, 0.0), point3(2.0, -1.0, 1.0)],
    )
    .unwrap();
    let extrusion = ExtrusionSurface::new(profile, vec3(0.0, 3.0, 0.0));

    let rev_profile = BezierCurve::new(vec![
        point3(1.5, 0.0, -1.0),
        point3(1.5, 0.0, 1.0),
    ])
    .unwrap();
    let revolution = RevolutionSurface::new(
        rev_profile,
        Axis3::new(point3(0.0, 0.0, 0.0), Direction3::Z),
    );

    let offset_plane = OffsetSurface::new(
        Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z),
        0.2,
    );

    for motion in rigid_motions() {
        // 1. NURBS saddle vs Plane
        let s1 = saddle.transformed(&motion);
        let p1 = plane.transformed(&motion);
        match intersect_general_surfaces(&s1, &p1) {
            GeneralSurfaceIntersection::Branches(branches) => {
                assert_eq!(branches.len(), 2, "saddle z=0.2 should give 2 hyperbola branches");
                for (idx, b) in branches.iter().enumerate() {
                    verify_branch_accuracy(&s1, &p1, b, &format!("saddle_plane_{idx}"));
                    verify_endpoint_on_boundary_or_singular(&s1, &p1, b, &format!("saddle_plane_{idx}"));
                }
            }
            other => panic!("expected Branches for saddle-plane, got {other:?}"),
        }

        // 2. Extrusion vs Revolution
        let e1 = extrusion.transformed(&motion);
        let r1 = revolution.transformed(&motion);
        match intersect_general_surfaces(&e1, &r1) {
            GeneralSurfaceIntersection::Branches(branches) => {
                assert!(!branches.is_empty(), "extrusion-revolution should intersect");
                for (idx, b) in branches.iter().enumerate() {
                    verify_branch_accuracy(&e1, &r1, b, &format!("ext_rev_{idx}"));
                    verify_endpoint_on_boundary_or_singular(&e1, &r1, b, &format!("ext_rev_{idx}"));
                }
            }
            other => panic!("expected Branches for extrusion-revolution, got {other:?}"),
        }

        // 3. NURBS saddle vs OffsetSurface(Plane)
        let o1 = offset_plane.transformed(&motion);
        match intersect_general_surfaces(&s1, &o1) {
            GeneralSurfaceIntersection::Branches(branches) => {
                assert_eq!(branches.len(), 2, "saddle vs offset plane should give 2 branches");
                for (idx, b) in branches.iter().enumerate() {
                    verify_branch_accuracy(&s1, &o1, b, &format!("saddle_offset_{idx}"));
                    verify_endpoint_on_boundary_or_singular(&s1, &o1, b, &format!("saddle_offset_{idx}"));
                }
            }
            other => panic!("expected Branches for saddle-offset, got {other:?}"),
        }
    }
}

#[test]
fn g6_3_bump_plane_interior_closed_loop() {
    let bump = bump_nurbs();
    let plane = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z);

    for motion in rigid_motions() {
        let b = bump.transformed(&motion);
        let p = plane.transformed(&motion);
        match intersect_general_surfaces(&b, &p) {
            GeneralSurfaceIntersection::Branches(branches) => {
                assert_eq!(branches.len(), 1, "bump-plane should produce 1 closed loop");
                let branch = &branches[0];
                assert!(branch.is_closed, "bump-plane branch must be a closed loop");
                verify_branch_accuracy(&b, &p, branch, "bump_plane");

                // Verify the loop stays strictly interior to the NURBS patch [0, 1]^2.
                let (t0, t1) = branch.pcurve_first.domain();
                for i in 0..64 {
                    let s = i as f64 / 63.0;
                    let uv = branch.pcurve_first.eval(t0 + (t1 - t0) * s);
                    assert!(
                        uv.x > 0.05 && uv.x < 0.95 && uv.y > 0.05 && uv.y < 0.95,
                        "loop should be away from patch boundary, got uv={uv:?}"
                    );
                }
            }
            other => panic!("expected closed loop Branch for bump-plane, got {other:?}"),
        }
    }
}

#[test]
fn g6_3_steinmetz_perpendicular_equal_cylinders_split_branches() {
    let cyl_z = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let cyl_x = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::X, 2.0).unwrap();

    for motion in rigid_motions() {
        let c1 = cyl_z.transformed(&motion);
        let c2 = cyl_x.transformed(&motion);
        let sing_pos = motion.transform_point(point3(0.0, 2.0, 0.0));
        let sing_neg = motion.transform_point(point3(0.0, -2.0, 0.0));

        match intersect_general_surfaces(&c1, &c2) {
            GeneralSurfaceIntersection::Branches(branches) => {
                assert_eq!(
                    branches.len(),
                    4,
                    "Steinmetz intersection must split into 4 branches at the two singular points"
                );
                let mut near_pos = 0usize;
                let mut near_neg = 0usize;
                for (idx, b) in branches.iter().enumerate() {
                    assert!(!b.is_closed, "split Steinmetz branches should not be closed loops");
                    verify_branch_accuracy(&c1, &c2, b, &format!("steinmetz_{idx}"));
                    let (t0, t1) = b.curve.domain();
                    let p0 = b.curve.eval(t0);
                    let p1 = b.curve.eval(t1);
                    let tol = 1e-4;
                    let hits_pos = p0.distance(sing_pos) <= tol || p1.distance(sing_pos) <= tol;
                    let hits_neg = p0.distance(sing_neg) <= tol || p1.distance(sing_neg) <= tol;
                    assert!(
                        hits_pos && hits_neg,
                        "branch {idx} endpoints should connect both singular points: p0={p0:?} p1={p1:?}"
                    );
                    if hits_pos {
                        near_pos += 1;
                    }
                    if hits_neg {
                        near_neg += 1;
                    }
                }
                assert_eq!(near_pos, 4, "all 4 branches share sing_pos endpoint");
                assert_eq!(near_neg, 4, "all 4 branches share sing_neg endpoint");
            }
            other => panic!("expected 4 split Branches for Steinmetz, got {other:?}"),
        }
    }
}

#[test]
fn g6_4_coincident_and_tangent_surfaces() {
    let plane_a = Plane::new(point3(0.0, 0.0, 0.0), Direction3::Z);
    let plane_b = Plane::new(point3(3.0, -2.0, 0.0), Direction3::Z);
    let cyl_a = Cylinder::new(point3(0.0, 0.0, 0.0), Direction3::Z, 2.0).unwrap();
    let cyl_b = Cylinder::new(point3(0.0, 0.0, 5.0), Direction3::Z, 2.0).unwrap();
    let sphere_tan = Sphere::new(point3(0.0, 0.0, 2.0), Direction3::Z, 2.0).unwrap();
    let cyl_tan = Cylinder::new(point3(0.0, 0.0, 2.0), Direction3::X, 2.0).unwrap();

    for motion in rigid_motions() {
        // 1. Coincident planes
        let pa = plane_a.transformed(&motion);
        let pb = plane_b.transformed(&motion);
        assert!(
            matches!(
                intersect_general_surfaces(&pa, &pb),
                GeneralSurfaceIntersection::Overlap(_)
            ),
            "coincident planes should return Overlap"
        );

        // 2. Coincident cylinders
        let ca = cyl_a.transformed(&motion);
        let cb = cyl_b.transformed(&motion);
        assert!(
            matches!(
                intersect_general_surfaces(&ca, &cb),
                GeneralSurfaceIntersection::Overlap(_)
            ),
            "coincident cylinders should return Overlap"
        );

        // 3. Sphere tangent to plane
        let sp = sphere_tan.transformed(&motion);
        let expected_pt = motion.transform_point(point3(0.0, 0.0, 0.0));
        match intersect_general_surfaces(&sp, &pa) {
            GeneralSurfaceIntersection::TangentPoint(evidence) => {
                assert!(
                    evidence.location.distance(expected_pt) <= 1e-4,
                    "tangent point location mismatch: {:?} vs {:?}",
                    evidence.location,
                    expected_pt
                );
                assert!(
                    evidence.residual <= LINEAR_TOLERANCE_MM * 16.0,
                    "tangent point residual too high: {:e}",
                    evidence.residual
                );
            }
            other => panic!("expected TangentPoint for sphere-plane, got {other:?}"),
        }

        // 4. Cylinder tangent to plane
        let ct = cyl_tan.transformed(&motion);
        match intersect_general_surfaces(&ct, &pa) {
            GeneralSurfaceIntersection::TangentCurve { branch, evidence } => {
                assert!(
                    evidence.residual <= LINEAR_TOLERANCE_MM * 16.0,
                    "tangent curve residual too high: {:e}",
                    evidence.residual
                );
                verify_branch_accuracy(&ct, &pa, &branch, "cyl_plane_tangent");
            }
            other => panic!("expected TangentCurve for cylinder-plane, got {other:?}"),
        }
    }
}

/// A line may cross a helical patch once per turn. Compare the isolated
/// crossings with sign changes of the turn number sampled far below the lead.
#[test]
fn line_meets_every_turn_of_a_helical_surface() {
    use cadpad_kernel::surfaces::HelicalSurface;
    let mut state = 0x9e37_79b9_u64;
    let mut random = |lo: f64, hi: f64| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        lo + (hi - lo) * ((state >> 33) as f64 / (1u64 << 31) as f64)
    };
    let axis = Axis3::new(point3(3.0, -2.0, 1.0), direction(vec3(0.2, 0.3, 1.0)));
    let (mut total, mut busiest) = (0, 0);
    // Sloped both ways and radial flanks, left- and right-handed.
    for (profile, hand) in [
        ([[-0.3, 1.44], [2.5, 0.96]], 1.0),
        ([[-0.3, 0.0], [2.5, 0.48]], -1.0),
        ([[2.5, 0.4], [-0.3, 0.4]], 1.0),
    ] {
        let s = HelicalSurface::new(axis, direction(vec3(1.0, 0.0, 0.0)), 5.2, 2.0, hand, 145.0, profile)
            .unwrap();
        for case in 0..60 {
            let from = axis.origin
                + axis.direction.as_vector() * random(5.0, 140.0)
                + vec3(random(-7.0, 7.0), random(-7.0, 7.0), 0.0);
            // Every third line runs nearly along the axis and meets many turns.
            let mut dir = vec3(random(-1.0, 1.0), random(-1.0, 1.0), random(-1.0, 1.0));
            if case % 3 == 0 {
                dir = axis.direction.as_vector() + dir * 0.05;
            }
            let dir = direction(dir);
            let roots = s.line_parameters(from, dir, -200.0, 200.0, 0.0);
            assert!(roots.windows(2).all(|w| w[0] < w[1]));
            for &t in &roots {
                let p = from + dir.as_vector() * t;
                let (u, v) = s.inverse(p).unwrap();
                assert!(s.eval(u, v).distance(p) < 1e-9, "root off the surface");
                assert!((-1e-9..=1.0 + 1e-9).contains(&v) && (-1e-9..=145.0 + 1e-9).contains(&u));
            }
            // Signed axial gap to the nearest ruling, valid inside the band.
            let gap = |t: f64| {
                let p = from + dir.as_vector() * t;
                let (u, v) = s.inverse(p)?;
                let rel = p - axis.origin;
                let z = rel.dot(axis.direction.as_vector());
                let rho = (rel - axis.direction.as_vector() * z).length();
                let w = (rho - 5.2 - profile[0][0]) / (profile[1][0] - profile[0][0]);
                let ruling = profile[0][1] + (profile[1][1] - profile[0][1]) * w;
                let g = z - u - ruling;
                let g = g - (g / 2.0).round() * 2.0;
                let on = (0.0..=1.0).contains(&w) && (0.0..=145.0).contains(&(z - g - ruling));
                (on && v.is_finite()).then_some(g)
            };
            let steps = 400_000;
            let mut count = 0;
            let mut last = None;
            for i in 0..=steps {
                let now = gap(-200.0 + 400.0 * f64::from(i) / f64::from(steps));
                if let (Some(a), Some(b)) = (last, now) {
                    let (a, b): (f64, f64) = (a, b);
                    if (a < 0.0) != (b < 0.0) && (a - b).abs() < 1.0 {
                        count += 1;
                    }
                }
                last = now;
            }
            assert!(
                roots.len().abs_diff(count) <= 1,
                "case {case}: {} roots, sampled {count}",
                roots.len()
            );
            total += roots.len();
            busiest = busiest.max(roots.len());
        }
    }
    assert!(total > 500 && busiest > 20, "{total} crossings, at most {busiest}");
}
