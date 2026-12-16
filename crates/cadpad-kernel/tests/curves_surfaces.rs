use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

use cadpad_kernel::curves::{
    Arc, BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Helix, Line, TrimmedCurve,
};
use cadpad_kernel::math::{
    Axis3, Direction3, Point2, Point3, Transform3, Vector3,
};
use cadpad_kernel::surfaces::{
    Cone, Curvatures, Cylinder, ExtrusionSurface, NurbsSurface, OffsetSurface,
    ParameterCurve, Plane, RevolutionSurface, Sphere, Surface, Torus,
    PCURVE_CONSISTENCY_SAMPLES, check_pcurve_consistency,
    check_pcurve_consistency_with_tolerance, pcurve_consistent,
    pcurve_consistent_with_tolerance, pcurve_max_deviation,
};
use cadpad_kernel::tolerance::CONFUSION_TOLERANCE_MM;

const REL_TOL: f64 = 1e-10;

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

fn assert_vector_close(actual: Vector3, expected: Vector3, tol: f64, label: &str) {
    assert_close(actual.x, expected.x, tol, &format!("{label}.x"));
    assert_close(actual.y, expected.y, tol, &format!("{label}.y"));
    assert_close(actual.z, expected.z, tol, &format!("{label}.z"));
}

fn direction(vector: Vector3) -> Direction3 {
    Direction3::new(vector).expect("non-zero direction")
}

fn rigid_motions() -> [Transform3; 3] {
    let axis = direction(Vector3::new(1.0, 2.0, 3.0));
    [
        Transform3::IDENTITY,
        Transform3::from_axis_angle(axis, 37.0_f64.to_radians()),
        Transform3::from_translation(Vector3::new(1e4, -1e4, 1e4)),
    ]
}

// ---------------------------------------------------------------------------
// Test-local references
// ---------------------------------------------------------------------------

fn binomial(n: usize, k: usize) -> f64 {
    let mut result = 1.0;
    for i in 0..k {
        result = result * (n - i) as f64 / (i + 1) as f64;
    }
    result
}

fn bernstein(n: usize, i: usize, t: f64) -> f64 {
    binomial(n, i) * t.powi(i as i32) * (1.0 - t).powi((n - i) as i32)
}

fn find_span_ref(n: usize, p: usize, u: f64, knots: &[f64]) -> usize {
    if u >= knots[n + 1] {
        return n;
    }
    if u <= knots[p] {
        return p;
    }
    let mut low = p;
    let mut high = n + 1;
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

fn de_boor_ref(points: &[Point3], knots: &[f64], degree: usize, u: f64) -> Point3 {
    let n = points.len() - 1;
    let span = find_span_ref(n, degree, u, knots);
    let mut d: Vec<Point3> = (0..=degree)
        .map(|j| points[span - degree + j])
        .collect();
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let denominator = knots[span + 1 + j - r] - knots[span - degree + j];
            let alpha = if denominator != 0.0 {
                (u - knots[span - degree + j]) / denominator
            } else {
                0.0
            };
            d[j] = d[j - 1] + (d[j] - d[j - 1]) * alpha;
        }
    }
    d[degree]
}

fn derivative_spline(
    degree: usize,
    knots: &[f64],
    points: &[Point3],
) -> (usize, Vec<f64>, Vec<Point3>) {
    let p = degree;
    let count = points.len();
    let mut derivative_points = Vec::with_capacity(count - 1);
    for i in 0..(count - 1) {
        let denominator = knots[i + p + 1] - knots[i + 1];
        let factor = if denominator != 0.0 {
            p as f64 / denominator
        } else {
            0.0
        };
        let delta = (points[i + 1] - points[i]) * factor;
        derivative_points.push(Point3::new(delta.x, delta.y, delta.z));
    }
    let derivative_knots = knots[1..knots.len() - 1].to_vec();
    (p - 1, derivative_knots, derivative_points)
}

fn circle_nurbs_control_points() -> Vec<Point3> {
    vec![
        Point3::new(1.0, 0.0, 0.0),
        Point3::new(1.0, 1.0, 0.0),
        Point3::new(0.0, 1.0, 0.0),
        Point3::new(-1.0, 1.0, 0.0),
        Point3::new(-1.0, 0.0, 0.0),
        Point3::new(-1.0, -1.0, 0.0),
        Point3::new(0.0, -1.0, 0.0),
        Point3::new(1.0, -1.0, 0.0),
        Point3::new(1.0, 0.0, 0.0),
    ]
}

fn circle_nurbs_weights() -> Vec<f64> {
    let w = FRAC_1_SQRT_2;
    vec![1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0]
}

fn circle_nurbs_knots() -> Vec<f64> {
    vec![
        0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 4.0,
    ]
}

fn de_boor_homogeneous(
    controls: &[[f64; 4]],
    knots: &[f64],
    degree: usize,
    u: f64,
) -> [f64; 4] {
    let n = controls.len() - 1;
    let span = find_span_ref(n, degree, u, knots);
    let mut d: Vec<[f64; 4]> = (0..=degree)
        .map(|j| controls[span - degree + j])
        .collect();
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let denominator = knots[span + 1 + j - r] - knots[span - degree + j];
            let alpha = if denominator != 0.0 {
                (u - knots[span - degree + j]) / denominator
            } else {
                0.0
            };
            let previous = d[j - 1];
            for (component, value) in d[j].iter_mut().enumerate() {
                *value = previous[component]
                    + (*value - previous[component]) * alpha;
            }
        }
    }
    d[degree]
}

fn homogeneous_derivative_spline(
    degree: usize,
    knots: &[f64],
    controls: &[[f64; 4]],
) -> (usize, Vec<f64>, Vec<[f64; 4]>) {
    let p = degree;
    let count = controls.len();
    let mut derivative_controls = Vec::with_capacity(count - 1);
    for i in 0..(count - 1) {
        let denominator = knots[i + p + 1] - knots[i + 1];
        let factor = if denominator != 0.0 {
            p as f64 / denominator
        } else {
            0.0
        };
        let mut control = [0.0; 4];
        for component in 0..4 {
            control[component] =
                (controls[i + 1][component] - controls[i][component]) * factor;
        }
        derivative_controls.push(control);
    }
    let derivative_knots = knots[1..knots.len() - 1].to_vec();
    (p - 1, derivative_knots, derivative_controls)
}

// ---------------------------------------------------------------------------
// Curve checks
// ---------------------------------------------------------------------------

fn check_curve_invariance<C: Curve>(curve: &C, samples: &[f64]) {
    for transform in rigid_motions() {
        let moved = curve.transformed(&transform);
        for &t in samples {
            let expected_point = transform.transform_point(curve.eval(t));
            assert_point_close(
                moved.eval(t),
                expected_point,
                REL_TOL,
                "curve eval invariance",
            );
            let expected_d1 =
                transform.transform_vector(curve.first_derivative(t));
            assert_vector_close(
                moved.first_derivative(t),
                expected_d1,
                REL_TOL,
                "curve d1 invariance",
            );
            let expected_d2 =
                transform.transform_vector(curve.second_derivative(t));
            assert_vector_close(
                moved.second_derivative(t),
                expected_d2,
                REL_TOL,
                "curve d2 invariance",
            );
            match (curve.tangent(t), moved.tangent(t)) {
                (Some(expected), Some(actual)) => {
                    let expected =
                        transform.transform_direction(expected).as_vector();
                    assert_vector_close(
                        actual.as_vector(),
                        expected,
                        REL_TOL,
                        "curve tangent invariance",
                    );
                }
                (None, None) => {}
                _ => panic!("tangent availability changed under rigid motion"),
            }
            match (curve.normal(t), moved.normal(t)) {
                (Some(expected), Some(actual)) => {
                    let expected =
                        transform.transform_direction(expected).as_vector();
                    assert_vector_close(
                        actual.as_vector(),
                        expected,
                        REL_TOL,
                        "curve normal invariance",
                    );
                }
                (None, None) => {}
                _ => panic!("normal availability changed under rigid motion"),
            }
            assert_close(
                moved.curvature(t),
                curve.curvature(t),
                REL_TOL,
                "curve curvature invariance",
            );
        }
    }
}

#[test]
fn line_matches_closed_form_and_has_rigid_invariance() {
    let origin = Point3::new(1.5, -2.0, 3.25);
    let dir = direction(Vector3::new(2.0, -1.0, 3.0));
    let line = Line::new(origin, dir);
    for i in 0..100 {
        let t = -5.0 + 10.0 * i as f64 / 99.0;
        let expected = origin + dir.as_vector() * t;
        assert_point_close(line.eval(t), expected, REL_TOL, "line eval");
        assert_vector_close(
            line.first_derivative(t),
            dir.as_vector(),
            REL_TOL,
            "line d1",
        );
        assert_vector_close(
            line.second_derivative(t),
            Vector3::ZERO,
            REL_TOL,
            "line d2",
        );
        assert_vector_close(
            line.tangent(t).unwrap().as_vector(),
            dir.as_vector(),
            REL_TOL,
            "line tangent",
        );
        assert!(line.normal(t).is_none());
        assert_close(line.curvature(t), 0.0, REL_TOL, "line curvature");
    }
    let from_points =
        Line::from_points(Point3::new(0.0, 0.0, 0.0), Point3::new(3.0, 4.0, 0.0))
            .unwrap();
    assert_point_close(
        from_points.eval(2.0),
        Point3::new(1.2, 1.6, 0.0),
        REL_TOL,
        "line from points",
    );
    check_curve_invariance(&line, &[-3.0, 0.0, 1.7, 4.2]);
}

#[test]
fn circle_and_arc_match_closed_form_and_have_rigid_invariance() {
    let center = Point3::new(-1.0, 2.5, 0.75);
    let normal = direction(Vector3::new(1.0, 2.0, 3.0));
    let radius = 2.4;
    let circle = Circle::with_x_axis(center, normal, Direction3::X, radius).unwrap();
    let x = circle.x_axis.as_vector();
    let y = circle.y_axis();
    for i in 0..100 {
        let t = TAU * (i as f64 + 0.5) / 100.0;
        let (sin, cos) = t.sin_cos();
        let radial = x * cos + y * sin;
        let tangential = y * cos - x * sin;
        assert_point_close(
            circle.eval(t),
            center + radial * radius,
            REL_TOL,
            "circle eval",
        );
        assert_vector_close(
            circle.first_derivative(t),
            tangential * radius,
            REL_TOL,
            "circle d1",
        );
        assert_vector_close(
            circle.second_derivative(t),
            radial * -radius,
            REL_TOL,
            "circle d2",
        );
        assert_vector_close(
            circle.tangent(t).unwrap().as_vector(),
            tangential,
            REL_TOL,
            "circle tangent",
        );
        assert_vector_close(
            circle.normal(t).unwrap().as_vector(),
            -radial,
            REL_TOL,
            "circle normal",
        );
        assert_close(circle.curvature(t), 1.0 / radius, REL_TOL, "circle curvature");
    }
    check_curve_invariance(
        &circle,
        &[0.0, 0.3, 1.9, PI, 4.4, TAU - 0.1],
    );

    let start = 0.35;
    let sweep = 1.7;
    let arc = Arc::new(circle, start, sweep);
    assert_eq!(arc.domain(), (start, start + sweep));
    for i in 0..100 {
        let t = start + sweep * i as f64 / 99.0;
        let (sin, cos) = t.sin_cos();
        let radial = x * cos + y * sin;
        assert_point_close(
            arc.eval(t),
            center + radial * radius,
            REL_TOL,
            "arc eval",
        );
        assert_vector_close(
            arc.first_derivative(t),
            (y * cos - x * sin) * radius,
            REL_TOL,
            "arc d1",
        );
        assert_vector_close(
            arc.second_derivative(t),
            radial * -radius,
            REL_TOL,
            "arc d2",
        );
    }
    check_curve_invariance(&arc, &[start, start + 0.5 * sweep, start + sweep]);
}

#[test]
fn ellipse_matches_closed_form_and_has_rigid_invariance() {
    let center = Point3::new(0.5, -1.25, 3.0);
    let normal = direction(Vector3::new(-2.0, 1.0, 0.5));
    let a = 3.1;
    let b = 1.3;
    let ellipse =
        Ellipse::with_x_axis(center, normal, Direction3::Y, a, b).unwrap();
    let x = ellipse.x_axis.as_vector();
    let y = ellipse.y_axis();
    for i in 0..100 {
        let t = TAU * (i as f64 + 0.5) / 100.0;
        let (sin, cos) = t.sin_cos();
        let expected = center + x * (a * cos) + y * (b * sin);
        let d1 = y * (b * cos) - x * (a * sin);
        let d2 = (x * (a * cos) + y * (b * sin)) * -1.0;
        assert_point_close(ellipse.eval(t), expected, REL_TOL, "ellipse eval");
        assert_vector_close(ellipse.first_derivative(t), d1, REL_TOL, "ellipse d1");
        assert_vector_close(ellipse.second_derivative(t), d2, REL_TOL, "ellipse d2");
        let speed = (a * a * sin * sin + b * b * cos * cos).sqrt();
        assert_close(
            ellipse.curvature(t),
            a * b / (speed * speed * speed),
            REL_TOL,
            "ellipse curvature",
        );
        assert_vector_close(
            ellipse.tangent(t).unwrap().as_vector(),
            d1 / d1.length(),
            REL_TOL,
            "ellipse tangent",
        );
    }
    check_curve_invariance(
        &ellipse,
        &[0.0, 0.4, 1.3, 2.7, 4.9, TAU - 0.2],
    );
}

#[test]
fn bezier_curves_match_bernstein_form_and_have_rigid_invariance() {
    let control = vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 2.0, -1.0),
        Point3::new(3.0, 0.5, 2.0),
        Point3::new(4.0, -1.0, 0.5),
    ];
    let bezier = BezierCurve::new(control.clone()).unwrap();
    assert_eq!(bezier.degree(), 3);
    for i in 0..100 {
        let t = i as f64 / 99.0;
        let mut expected = Vector3::ZERO;
        for (index, point) in control.iter().enumerate() {
            expected += point.to_vector() * bernstein(3, index, t);
        }
        let mut d1 = Vector3::ZERO;
        for index in 0..3 {
            d1 += (control[index + 1] - control[index])
                * (3.0 * bernstein(2, index, t));
        }
        let mut d2 = Vector3::ZERO;
        for index in 0..2 {
            let second = control[index + 2].to_vector()
                - control[index + 1].to_vector() * 2.0
                + control[index].to_vector();
            d2 += second * (6.0 * bernstein(1, index, t));
        }
        assert_point_close(
            bezier.eval(t),
            expected.to_point(),
            REL_TOL,
            "bezier eval",
        );
        assert_vector_close(bezier.first_derivative(t), d1, REL_TOL, "bezier d1");
        assert_vector_close(
            bezier.second_derivative(t),
            d2,
            REL_TOL,
            "bezier d2",
        );
    }
    check_curve_invariance(&bezier, &[0.0, 0.2, 0.5, 0.8, 1.0]);

    let rational_control = vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(2.0, 1.0, 0.5),
        Point3::new(3.0, -1.0, 2.0),
    ];
    let weights = vec![1.0, 0.7, 1.8];
    let rational =
        BezierCurve::rational(rational_control.clone(), weights.clone()).unwrap();
    assert!(rational.is_rational());
    for i in 0..100 {
        let t = i as f64 / 99.0;
        let one_minus_t = 1.0 - t;
        let b = [
            one_minus_t * one_minus_t,
            2.0 * t * one_minus_t,
            t * t,
        ];
        let db = [
            -2.0 * one_minus_t,
            2.0 - 4.0 * t,
            2.0 * t,
        ];
        let ddb = [2.0, -4.0, 2.0];
        let mut w = 0.0;
        let mut dw = 0.0;
        let mut ddw = 0.0;
        let mut a = Vector3::ZERO;
        let mut da = Vector3::ZERO;
        let mut dda = Vector3::ZERO;
        for index in 0..3 {
            w += weights[index] * b[index];
            dw += weights[index] * db[index];
            ddw += weights[index] * ddb[index];
            a += rational_control[index].to_vector() * (weights[index] * b[index]);
            da += rational_control[index].to_vector() * (weights[index] * db[index]);
            dda += rational_control[index].to_vector() * (weights[index] * ddb[index]);
        }
        let point = a / w;
        let first = (da - point * dw) / w;
        let second = (dda - first * (2.0 * dw) - point * ddw) / w;
        assert_point_close(
            rational.eval(t),
            point.to_point(),
            REL_TOL,
            "rational bezier eval",
        );
        assert_vector_close(
            rational.first_derivative(t),
            first,
            REL_TOL,
            "rational bezier d1",
        );
        assert_vector_close(
            rational.second_derivative(t),
            second,
            REL_TOL,
            "rational bezier d2",
        );
    }
    check_curve_invariance(&rational, &[0.0, 0.3, 0.61, 1.0]);
}

#[test]
fn bspline_matches_de_boor_reference_and_has_rigid_invariance() {
    let knots = vec![
        0.0, 0.0, 0.0, 0.0, 0.4, 0.7, 1.0, 1.0, 1.0, 1.0,
    ];
    let control = vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 2.0, 0.5),
        Point3::new(2.0, -1.0, 1.5),
        Point3::new(3.5, 0.5, 0.25),
        Point3::new(4.0, -0.5, 2.0),
        Point3::new(5.0, 1.0, 0.75),
    ];
    let spline = BSplineCurve::new(3, knots.clone(), control.clone()).unwrap();
    let (p1, k1, q1) = derivative_spline(3, &knots, &control);
    let (p2, k2, q2) = derivative_spline(p1, &k1, &q1);
    assert_eq!(spline.domain(), (0.0, 1.0));
    for i in 0..100 {
        let t = i as f64 / 99.0;
        let expected_point = de_boor_ref(&control, &knots, 3, t);
        let expected_d1 = de_boor_ref(&q1, &k1, p1, t).to_vector();
        let expected_d2 = de_boor_ref(&q2, &k2, p2, t).to_vector();
        assert_point_close(
            spline.eval(t),
            expected_point,
            REL_TOL,
            "bspline eval",
        );
        assert_vector_close(
            spline.first_derivative(t),
            expected_d1,
            REL_TOL,
            "bspline d1",
        );
        assert_vector_close(
            spline.second_derivative(t),
            expected_d2,
            REL_TOL,
            "bspline d2",
        );
    }
    check_curve_invariance(&spline, &[0.0, 0.25, 0.4, 0.55, 0.7, 0.9, 1.0]);

    let normalized = spline.normalized();
    assert_eq!(normalized.domain(), (0.0, 1.0));
    let reversed = spline.reversed();
    assert_eq!(reversed.domain(), (0.0, 1.0));
    for i in 0..100 {
        let s = i as f64 / 99.0;
        assert_point_close(
            normalized.eval(s),
            spline.eval(s),
            REL_TOL,
            "normalized bspline",
        );
        assert_point_close(
            reversed.eval(s),
            spline.eval(1.0 - s),
            REL_TOL,
            "reversed bspline",
        );
    }
}

#[test]
fn nurbs_circle_matches_analytic_circle_and_has_rigid_invariance() {
    let nurbs = BSplineCurve::rational(
        2,
        circle_nurbs_knots(),
        circle_nurbs_control_points(),
        circle_nurbs_weights(),
    )
    .unwrap();
    assert!(nurbs.is_rational());
    let control_points = circle_nurbs_control_points();
    let weights = circle_nurbs_weights();
    let knots = circle_nurbs_knots();
    let homogeneous: Vec<[f64; 4]> = control_points
        .iter()
        .zip(weights.iter())
        .map(|(point, weight)| {
            [
                point.x * weight,
                point.y * weight,
                point.z * weight,
                *weight,
            ]
        })
        .collect();
    let (p1, k1, q1) = homogeneous_derivative_spline(2, &knots, &homogeneous);
    let (p2, k2, q2) = homogeneous_derivative_spline(p1, &k1, &q1);
    for i in 0..100 {
        let u = 0.017 + 3.966 * i as f64 / 99.0;
        let h0 = de_boor_homogeneous(&homogeneous, &knots, 2, u);
        let h1 = de_boor_homogeneous(&q1, &k1, p1, u);
        let h2 = de_boor_homogeneous(&q2, &k2, p2, u);
        let w0 = h0[3];
        let position =
            Vector3::new(h0[0], h0[1], h0[2]) / w0;
        let first = (Vector3::new(h1[0], h1[1], h1[2])
            - position * h1[3])
            / w0;
        let second = (Vector3::new(h2[0], h2[1], h2[2])
            - first * (2.0 * h1[3])
            - position * h2[3])
            / w0;
        let actual_point = nurbs.eval(u);
        assert_point_close(
            actual_point,
            position.to_point(),
            REL_TOL,
            "nurbs circle eval",
        );
        assert_vector_close(
            nurbs.first_derivative(u),
            first,
            REL_TOL,
            "nurbs circle d1",
        );
        assert_vector_close(
            nurbs.second_derivative(u),
            second,
            REL_TOL,
            "nurbs circle d2",
        );
        assert_close(
            actual_point.to_vector().length(),
            1.0,
            REL_TOL,
            "nurbs circle radius",
        );
        assert_close(
            nurbs.curvature(u),
            1.0,
            REL_TOL,
            "nurbs circle curvature",
        );
    }
    let normalized = nurbs.normalized();
    assert_eq!(normalized.domain(), (0.0, 1.0));
    let reversed = nurbs.reversed();
    assert_eq!(reversed.domain(), (0.0, 4.0));
    for i in 0..100 {
        let s = (i as f64 + 0.5) / 100.0;
        assert_point_close(
            normalized.eval(s),
            nurbs.eval(4.0 * s),
            REL_TOL,
            "normalized nurbs circle",
        );
        assert_point_close(
            reversed.eval(4.0 * s),
            nurbs.eval(4.0 - 4.0 * s),
            REL_TOL,
            "reversed nurbs circle",
        );
    }
    check_curve_invariance(&nurbs, &[0.0, 0.4, 1.0, 2.3, 3.1, 4.0]);
}

#[test]
fn trimmed_curve_matches_basis_and_has_rigid_invariance() {
    let circle = Circle::new(Point3::new(1.0, -2.0, 0.5), Direction3::Z, 2.0).unwrap();
    let start = 0.25;
    let end = 2.1;
    let trimmed = TrimmedCurve::new(circle, start, end);
    assert_eq!(trimmed.domain(), (start, end));
    for i in 0..100 {
        let s = i as f64 / 99.0;
        let t = start + (end - start) * s;
        assert_point_close(
            trimmed.eval(t),
            circle.eval(t),
            REL_TOL,
            "trimmed eval",
        );
        assert_vector_close(
            trimmed.first_derivative(t),
            circle.first_derivative(t),
            REL_TOL,
            "trimmed d1",
        );
        assert_point_close(
            trimmed.eval_normalized(s),
            circle.eval(t),
            REL_TOL,
            "trimmed normalized",
        );
    }
    check_curve_invariance(
        &trimmed,
        &[start, start + 0.3 * (end - start), end],
    );
}

#[test]
fn helix_matches_closed_form_and_has_rigid_invariance() {
    let axis = Axis3::new(
        Point3::new(1.0, 2.0, 3.0),
        direction(Vector3::new(1.0, 2.0, 3.0)),
    );
    let radius = 2.5;
    let pitch = 3.0;
    let helix = Helix::with_x_axis(axis, Direction3::X, radius, pitch).unwrap();
    let x = helix.x_axis.as_vector();
    let y = helix.axis.direction.cross(helix.x_axis);
    let z = helix.axis.direction.as_vector();
    let c = pitch / TAU;
    for i in 0..100 {
        let t = -TAU + 3.0 * TAU * i as f64 / 99.0;
        let (sin, cos) = t.sin_cos();
        let radial = x * cos + y * sin;
        let tangential = y * cos - x * sin;
        let expected = axis.origin + radial * radius + z * (c * t);
        let d1 = tangential * radius + z * c;
        let d2 = radial * -radius;
        assert_point_close(helix.eval(t), expected, REL_TOL, "helix eval");
        assert_vector_close(helix.first_derivative(t), d1, REL_TOL, "helix d1");
        assert_vector_close(helix.second_derivative(t), d2, REL_TOL, "helix d2");
        assert_vector_close(
            helix.tangent(t).unwrap().as_vector(),
            d1 / d1.length(),
            REL_TOL,
            "helix tangent",
        );
        assert_vector_close(
            helix.normal(t).unwrap().as_vector(),
            -radial,
            REL_TOL,
            "helix normal",
        );
        assert_close(
            helix.curvature(t),
            radius / (radius * radius + c * c),
            REL_TOL,
            "helix curvature",
        );
    }
    check_curve_invariance(&helix, &[-1.0, 0.0, 0.7, 2.4, 5.1]);
}

// ---------------------------------------------------------------------------
// Surface checks
// ---------------------------------------------------------------------------

fn check_surface_invariance<S: Surface>(surface: &S, params: &[(f64, f64)]) {
    for transform in rigid_motions() {
        let moved = surface.transformed(&transform);
        for &(u, v) in params {
            let expected_point = transform.transform_point(surface.eval(u, v));
            assert_point_close(
                moved.eval(u, v),
                expected_point,
                REL_TOL,
                "surface eval invariance",
            );
            let (du, dv) = surface.first_derivatives(u, v);
            let (moved_du, moved_dv) = moved.first_derivatives(u, v);
            assert_vector_close(
                moved_du,
                transform.transform_vector(du),
                REL_TOL,
                "surface du invariance",
            );
            assert_vector_close(
                moved_dv,
                transform.transform_vector(dv),
                REL_TOL,
                "surface dv invariance",
            );
            let (duu, duv, dvv) = surface.second_derivatives(u, v);
            let (moved_duu, moved_duv, moved_dvv) = moved.second_derivatives(u, v);
            assert_vector_close(
                moved_duu,
                transform.transform_vector(duu),
                REL_TOL,
                "surface duu invariance",
            );
            assert_vector_close(
                moved_duv,
                transform.transform_vector(duv),
                REL_TOL,
                "surface duv invariance",
            );
            assert_vector_close(
                moved_dvv,
                transform.transform_vector(dvv),
                REL_TOL,
                "surface dvv invariance",
            );
            match (surface.normal(u, v), moved.normal(u, v)) {
                (Some(expected), Some(actual)) => {
                    let expected =
                        transform.transform_direction(expected).as_vector();
                    assert_vector_close(
                        actual.as_vector(),
                        expected,
                        REL_TOL,
                        "surface normal invariance",
                    );
                }
                (None, None) => {}
                _ => panic!("normal availability changed under rigid motion"),
            }
            let base_curvatures = surface.curvatures(u, v);
            let moved_curvatures = moved.curvatures(u, v);
            assert_close(
                moved_curvatures.principal.0,
                base_curvatures.principal.0,
                REL_TOL,
                "surface k_max invariance",
            );
            assert_close(
                moved_curvatures.principal.1,
                base_curvatures.principal.1,
                REL_TOL,
                "surface k_min invariance",
            );
            assert_close(
                moved_curvatures.gaussian,
                base_curvatures.gaussian,
                REL_TOL,
                "surface gaussian invariance",
            );
            assert_close(
                moved_curvatures.mean,
                base_curvatures.mean,
                REL_TOL,
                "surface mean invariance",
            );
        }
    }
}

#[test]
fn plane_matches_closed_form_and_has_rigid_invariance() {
    let origin = Point3::new(0.5, -2.0, 2.5);
    let normal = direction(Vector3::new(1.0, 2.0, 3.0));
    let plane = Plane::with_x_axis(origin, normal, Direction3::X).unwrap();
    let x = plane.x_axis.as_vector();
    let y = plane.y_axis();
    for i in 0..10 {
        for j in 0..10 {
            let u = -3.0 + 7.0 * (i as f64 + 0.5) / 10.0;
            let v = 2.0 - 5.5 * (j as f64 + 0.5) / 10.0;
            assert_point_close(
                plane.eval(u, v),
                origin + x * u + y * v,
                REL_TOL,
                "plane eval",
            );
            let (du, dv) = plane.first_derivatives(u, v);
            assert_vector_close(du, x, REL_TOL, "plane du");
            assert_vector_close(dv, y, REL_TOL, "plane dv");
            let (duu, duv, dvv) = plane.second_derivatives(u, v);
            assert_vector_close(duu, Vector3::ZERO, REL_TOL, "plane duu");
            assert_vector_close(duv, Vector3::ZERO, REL_TOL, "plane duv");
            assert_vector_close(dvv, Vector3::ZERO, REL_TOL, "plane dvv");
            assert_vector_close(
                plane.normal(u, v).unwrap().as_vector(),
                normal.as_vector(),
                REL_TOL,
                "plane normal",
            );
            let curvatures = plane.curvatures(u, v);
            assert_eq!(curvatures.principal, (0.0, 0.0));
            assert_close(curvatures.gaussian, 0.0, REL_TOL, "plane K");
            assert_close(curvatures.mean, 0.0, REL_TOL, "plane H");
        }
    }
    check_surface_invariance(&plane, &[(0.0, 0.0), (1.2, -0.7), (-2.0, 3.0)]);
}

#[test]
fn cylinder_matches_closed_form_and_has_rigid_invariance() {
    let origin = Point3::new(1.0, -0.5, 2.0);
    let axis = direction(Vector3::new(0.3, -1.0, 2.0));
    let radius = 2.3;
    let cylinder =
        Cylinder::with_x_axis(origin, axis, Direction3::X, radius).unwrap();
    let x = cylinder.x_axis.as_vector();
    let y = cylinder.y_axis();
    let z = axis.as_vector();
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = -2.0 + 7.0 * (j as f64 + 0.5) / 10.0;
            let (sin, cos) = u.sin_cos();
            let radial = x * cos + y * sin;
            let tangential = y * cos - x * sin;
            assert_point_close(
                cylinder.eval(u, v),
                origin + radial * radius + z * v,
                REL_TOL,
                "cylinder eval",
            );
            let (du, dv) = cylinder.first_derivatives(u, v);
            assert_vector_close(du, tangential * radius, REL_TOL, "cylinder du");
            assert_vector_close(dv, z, REL_TOL, "cylinder dv");
            let (duu, duv, dvv) = cylinder.second_derivatives(u, v);
            assert_vector_close(duu, radial * -radius, REL_TOL, "cylinder duu");
            assert_vector_close(duv, Vector3::ZERO, REL_TOL, "cylinder duv");
            assert_vector_close(dvv, Vector3::ZERO, REL_TOL, "cylinder dvv");
            assert_vector_close(
                cylinder.normal(u, v).unwrap().as_vector(),
                radial,
                REL_TOL,
                "cylinder normal",
            );
            let curvatures = cylinder.curvatures(u, v);
            assert_close(curvatures.principal.0, 0.0, REL_TOL, "cylinder k_max");
            assert_close(
                curvatures.principal.1,
                -1.0 / radius,
                REL_TOL,
                "cylinder k_min",
            );
            assert_close(curvatures.gaussian, 0.0, REL_TOL, "cylinder K");
            assert_close(
                curvatures.mean,
                -0.5 / radius,
                REL_TOL,
                "cylinder H",
            );
        }
    }
    check_surface_invariance(
        &cylinder,
        &[(0.0, 0.0), (1.7, -1.2), (4.1, 2.5)],
    );
}

#[test]
fn cone_matches_closed_form_and_has_rigid_invariance() {
    let apex = Point3::new(-1.0, 2.0, 0.5);
    let axis = direction(Vector3::new(1.0, -2.0, 0.5));
    let half_angle = 0.4;
    let cone = Cone::with_x_axis(apex, axis, Direction3::X, half_angle).unwrap();
    let x = cone.x_axis.as_vector();
    let y = cone.y_axis();
    let z = axis.as_vector();
    let tan_angle = half_angle.tan();
    let (sin_angle, cos_angle) = half_angle.sin_cos();
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = 0.5 + 3.5 * (j as f64 + 0.5) / 10.0;
            let (sin, cos) = u.sin_cos();
            let radial = x * cos + y * sin;
            let tangential = y * cos - x * sin;
            assert_point_close(
                cone.eval(u, v),
                apex + radial * (v * tan_angle) + z * v,
                REL_TOL,
                "cone eval",
            );
            let (du, dv) = cone.first_derivatives(u, v);
            assert_vector_close(
                du,
                tangential * (v * tan_angle),
                REL_TOL,
                "cone du",
            );
            assert_vector_close(dv, radial * tan_angle + z, REL_TOL, "cone dv");
            let (duu, duv, dvv) = cone.second_derivatives(u, v);
            assert_vector_close(
                duu,
                radial * (-v * tan_angle),
                REL_TOL,
                "cone duu",
            );
            assert_vector_close(duv, tangential * tan_angle, REL_TOL, "cone duv");
            assert_vector_close(dvv, Vector3::ZERO, REL_TOL, "cone dvv");
            let expected_normal = radial * cos_angle - z * sin_angle;
            assert_vector_close(
                cone.normal(u, v).unwrap().as_vector(),
                expected_normal,
                REL_TOL,
                "cone normal",
            );
            let k_meridian =
                -(cos_angle * cos_angle) / (v * sin_angle);
            let curvatures = cone.curvatures(u, v);
            assert_close(
                curvatures.principal.0,
                0.0,
                REL_TOL,
                "cone k_max",
            );
            assert_close(
                curvatures.principal.1,
                k_meridian,
                REL_TOL,
                "cone k_min",
            );
            assert_close(curvatures.gaussian, 0.0, REL_TOL, "cone K");
            assert_close(
                curvatures.mean,
                0.5 * k_meridian,
                REL_TOL,
                "cone H",
            );
        }
    }
    check_surface_invariance(
        &cone,
        &[(0.2, 0.8), (1.1, 2.0), (4.6, 3.3)],
    );
}

#[test]
fn sphere_matches_closed_form_and_has_rigid_invariance() {
    let center = Point3::new(1.0, -2.0, 3.0);
    let axis = direction(Vector3::new(0.5, 1.0, -2.0));
    let radius = 3.2;
    let sphere = Sphere::with_x_axis(center, axis, Direction3::X, radius).unwrap();
    let x = sphere.x_axis.as_vector();
    let y = sphere.y_axis();
    let z = axis.as_vector();
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = -1.3 + 2.6 * (j as f64 + 0.5) / 10.0;
            let (sin_u, cos_u) = u.sin_cos();
            let (sin_v, cos_v) = v.sin_cos();
            let horizontal = x * cos_u + y * sin_u;
            let tangential = y * cos_u - x * sin_u;
            let radial = horizontal * cos_v + z * sin_v;
            assert_point_close(
                sphere.eval(u, v),
                center + radial * radius,
                REL_TOL,
                "sphere eval",
            );
            let (du, dv) = sphere.first_derivatives(u, v);
            assert_vector_close(
                du,
                tangential * (radius * cos_v),
                REL_TOL,
                "sphere du",
            );
            assert_vector_close(
                dv,
                (z * cos_v - horizontal * sin_v) * radius,
                REL_TOL,
                "sphere dv",
            );
            let (duu, duv, dvv) = sphere.second_derivatives(u, v);
            assert_vector_close(
                duu,
                horizontal * (-radius * cos_v),
                REL_TOL,
                "sphere duu",
            );
            assert_vector_close(
                duv,
                tangential * (-radius * sin_v),
                REL_TOL,
                "sphere duv",
            );
            assert_vector_close(dvv, radial * -radius, REL_TOL, "sphere dvv");
            assert_vector_close(
                sphere.normal(u, v).unwrap().as_vector(),
                radial,
                REL_TOL,
                "sphere normal",
            );
            let curvatures = sphere.curvatures(u, v);
            assert_close(
                curvatures.principal.0,
                -1.0 / radius,
                REL_TOL,
                "sphere k_max",
            );
            assert_close(
                curvatures.principal.1,
                -1.0 / radius,
                REL_TOL,
                "sphere k_min",
            );
            assert_close(
                curvatures.gaussian,
                1.0 / (radius * radius),
                REL_TOL,
                "sphere K",
            );
            assert_close(
                curvatures.mean,
                -1.0 / radius,
                REL_TOL,
                "sphere H",
            );
        }
    }
    check_surface_invariance(
        &sphere,
        &[(0.3, 0.0), (1.4, 0.7), (4.2, -0.8)],
    );
}

#[test]
fn torus_matches_closed_form_and_has_rigid_invariance() {
    let center = Point3::new(0.5, 1.5, -2.0);
    let axis = direction(Vector3::new(2.0, -1.0, 1.0));
    let major = 5.0;
    let minor = 1.2;
    let torus =
        Torus::with_x_axis(center, axis, Direction3::X, major, minor).unwrap();
    let x = torus.x_axis.as_vector();
    let y = torus.y_axis();
    let z = axis.as_vector();
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = TAU * (j as f64 + 0.5) / 10.0;
            let (sin_u, cos_u) = u.sin_cos();
            let (sin_v, cos_v) = v.sin_cos();
            let horizontal = x * cos_u + y * sin_u;
            let tangential = y * cos_u - x * sin_u;
            let ring = major + minor * cos_v;
            assert_point_close(
                torus.eval(u, v),
                center + horizontal * ring + z * (minor * sin_v),
                REL_TOL,
                "torus eval",
            );
            let (du, dv) = torus.first_derivatives(u, v);
            assert_vector_close(du, tangential * ring, REL_TOL, "torus du");
            assert_vector_close(
                dv,
                (z * cos_v - horizontal * sin_v) * minor,
                REL_TOL,
                "torus dv",
            );
            let (duu, duv, dvv) = torus.second_derivatives(u, v);
            assert_vector_close(duu, horizontal * -ring, REL_TOL, "torus duu");
            assert_vector_close(
                duv,
                tangential * (-minor * sin_v),
                REL_TOL,
                "torus duv",
            );
            assert_vector_close(
                dvv,
                (horizontal * cos_v + z * sin_v) * -minor,
                REL_TOL,
                "torus dvv",
            );
            let normal = horizontal * cos_v + z * sin_v;
            assert_vector_close(
                torus.normal(u, v).unwrap().as_vector(),
                normal,
                REL_TOL,
                "torus normal",
            );
            let k_major = -cos_v / ring;
            let k_minor = -1.0 / minor;
            let curvatures = torus.curvatures(u, v);
            let expected = Curvatures::from_principal(k_major, k_minor);
            assert_close(
                curvatures.principal.0,
                expected.principal.0,
                REL_TOL,
                "torus k_max",
            );
            assert_close(
                curvatures.principal.1,
                expected.principal.1,
                REL_TOL,
                "torus k_min",
            );
            assert_close(
                curvatures.gaussian,
                k_major * k_minor,
                REL_TOL,
                "torus K",
            );
            assert_close(
                curvatures.mean,
                0.5 * (k_major + k_minor),
                REL_TOL,
                "torus H",
            );
        }
    }
    check_surface_invariance(
        &torus,
        &[(0.0, 0.0), (1.3, 0.4), (3.8, 2.2)],
    );
}

#[test]
fn nurbs_surface_plane_and_rational_cylinder_match_closed_forms() {
    let origin = Point3::new(1.0, 2.0, 3.0);
    let plane_nurbs = NurbsSurface::new(
        1,
        1,
        vec![0.0, 0.0, 1.0, 1.0],
        vec![0.0, 0.0, 1.0, 1.0],
        vec![
            vec![origin, origin + Vector3::Y],
            vec![origin + Vector3::X, origin + Vector3::X + Vector3::Y],
        ],
    )
    .unwrap();
    let plane = Plane::with_x_axis(origin, Direction3::Z, Direction3::X).unwrap();
    assert_eq!(plane_nurbs.domain(), ((0.0, 1.0), (0.0, 1.0)));
    for i in 0..10 {
        for j in 0..10 {
            let u = (i as f64 + 0.5) / 10.0;
            let v = (j as f64 + 0.5) / 10.0;
            assert_point_close(
                plane_nurbs.eval(u, v),
                plane.eval(u, v),
                REL_TOL,
                "nurbs plane eval",
            );
            let (du, dv) = plane_nurbs.first_derivatives(u, v);
            let (pdu, pdv) = plane.first_derivatives(u, v);
            assert_vector_close(du, pdu, REL_TOL, "nurbs plane du");
            assert_vector_close(dv, pdv, REL_TOL, "nurbs plane dv");
            let (duu, duv, dvv) = plane_nurbs.second_derivatives(u, v);
            assert_vector_close(duu, Vector3::ZERO, REL_TOL, "nurbs plane duu");
            assert_vector_close(duv, Vector3::ZERO, REL_TOL, "nurbs plane duv");
            assert_vector_close(dvv, Vector3::ZERO, REL_TOL, "nurbs plane dvv");
            assert_vector_close(
                plane_nurbs.normal(u, v).unwrap().as_vector(),
                Direction3::Z.as_vector(),
                REL_TOL,
                "nurbs plane normal",
            );
        }
    }
    check_surface_invariance(
        &plane_nurbs,
        &[(0.1, 0.2), (0.5, 0.7), (0.9, 0.4)],
    );

    let circle_points = circle_nurbs_control_points();
    let circle_weights = circle_nurbs_weights();
    let control_points: Vec<Vec<Point3>> = circle_points
        .iter()
        .map(|point| {
            vec![
                *point,
                Point3::new(point.x, point.y, 1.0),
            ]
        })
        .collect();
    let weights: Vec<Vec<f64>> = circle_weights
        .iter()
        .map(|weight| vec![*weight, *weight])
        .collect();
    let cylinder_nurbs = NurbsSurface::rational(
        2,
        1,
        circle_nurbs_knots(),
        vec![0.0, 0.0, 1.0, 1.0],
        control_points,
        weights,
    )
    .unwrap();
    assert!(cylinder_nurbs.is_rational());
    let ground_circle = BSplineCurve::rational(
        2,
        circle_nurbs_knots(),
        circle_nurbs_control_points(),
        circle_nurbs_weights(),
    )
    .unwrap();
    for i in 0..10 {
        for j in 0..10 {
            let u = 0.013 + 3.97 * (i as f64 + 0.5) / 10.0;
            let v = 0.02 + 0.96 * (j as f64 + 0.5) / 10.0;
            let expected_point = ground_circle.eval(u) + Vector3::Z * v;
            assert_point_close(
                cylinder_nurbs.eval(u, v),
                expected_point,
                REL_TOL,
                "nurbs cylinder eval",
            );
            let (du, dv) = cylinder_nurbs.first_derivatives(u, v);
            assert_vector_close(
                du,
                ground_circle.first_derivative(u),
                REL_TOL,
                "nurbs cylinder du",
            );
            assert_vector_close(dv, Vector3::Z, REL_TOL, "nurbs cylinder dv");
            let (duu, duv, dvv) = cylinder_nurbs.second_derivatives(u, v);
            assert_vector_close(
                duu,
                ground_circle.second_derivative(u),
                REL_TOL,
                "nurbs cylinder duu",
            );
            assert_vector_close(duv, Vector3::ZERO, REL_TOL, "nurbs cylinder duv");
            assert_vector_close(dvv, Vector3::ZERO, REL_TOL, "nurbs cylinder dvv");
            let expected_normal = Vector3::new(
                expected_point.x,
                expected_point.y,
                0.0,
            );
            let normal = cylinder_nurbs.normal(u, v).unwrap();
            assert_vector_close(
                normal.as_vector(),
                expected_normal,
                REL_TOL,
                "nurbs cylinder normal",
            );
            let a = cylinder_nurbs.curvatures(u, v);
            assert_close(a.principal.0, 0.0, REL_TOL, "nurbs cyl k_max");
            assert_close(a.principal.1, -1.0, REL_TOL, "nurbs cyl k_min");
            assert_close(a.gaussian, 0.0, REL_TOL, "nurbs cyl K");
            assert_close(a.mean, -0.5, REL_TOL, "nurbs cyl H");
        }
    }
    // At interior span boundaries the rational cylinder remains G1 continuous.
    for knot in [1.0, 2.0, 3.0] {
        let expected_point = ground_circle.eval(knot) + Vector3::Z * 0.5;
        assert_point_close(
            cylinder_nurbs.eval(knot, 0.5),
            expected_point,
            REL_TOL,
            "nurbs cylinder knot eval",
        );
        let (du, _) = cylinder_nurbs.first_derivatives(knot, 0.5);
        assert_vector_close(
            du,
            ground_circle.first_derivative(knot),
            REL_TOL,
            "nurbs cylinder knot continuity",
        );
        let normal = cylinder_nurbs.normal(knot, 0.5).unwrap();
        let expected = Vector3::new(expected_point.x, expected_point.y, 0.0);
        assert_vector_close(
            normal.as_vector(),
            expected,
            REL_TOL,
            "nurbs cylinder knot normal",
        );
    }
    check_surface_invariance(
        &cylinder_nurbs,
        &[(0.3, 0.1), (1.7, 0.5), (3.2, 0.9)],
    );
}

#[test]
fn extrusion_and_revolution_surfaces_match_closed_forms() {
    let radius = 2.1;
    let height = 3.4;
    let circle = Circle::with_x_axis(
        Point3::new(0.5, -1.0, 2.0),
        Direction3::Z,
        Direction3::X,
        radius,
    )
    .unwrap();
    let extrusion =
        ExtrusionSurface::new(circle, Direction3::Z.as_vector() * height);
    let cylinder =
        Cylinder::with_x_axis(circle.center, Direction3::Z, Direction3::X, radius)
            .unwrap();
    assert_eq!(extrusion.domain().1, (0.0, 1.0));
    for i in 0..10 {
        for j in 0..10 {
            let u = circle.domain().0
                + (circle.domain().1 - circle.domain().0)
                    * (i as f64 + 0.5)
                    / 10.0;
            let v = (j as f64 + 0.5) / 10.0;
            assert_point_close(
                extrusion.eval(u, v),
                cylinder.eval(u, height * v),
                REL_TOL,
                "extrusion eval",
            );
            let (du, dv) = extrusion.first_derivatives(u, v);
            let (cdu, cdv) = cylinder.first_derivatives(u, height * v);
            assert_vector_close(du, cdu, REL_TOL, "extrusion du");
            assert_vector_close(dv, cdv * height, REL_TOL, "extrusion dv");
            let (duu, duv, dvv) = extrusion.second_derivatives(u, v);
            let (cduu, cduv, cdvv) = cylinder.second_derivatives(u, height * v);
            assert_vector_close(duu, cduu, REL_TOL, "extrusion duu");
            assert_vector_close(duv, cduv * height, REL_TOL, "extrusion duv");
            assert_vector_close(
                dvv,
                cdvv * (height * height),
                REL_TOL,
                "extrusion dvv",
            );
            assert_vector_close(
                extrusion.normal(u, v).unwrap().as_vector(),
                cylinder.normal(u, height * v).unwrap().as_vector(),
                REL_TOL,
                "extrusion normal",
            );
            let a = extrusion.curvatures(u, v);
            let b = cylinder.curvatures(u, height * v);
            assert_close(a.principal.0, b.principal.0, REL_TOL, "extrusion k_max");
            assert_close(a.principal.1, b.principal.1, REL_TOL, "extrusion k_min");
            assert_close(a.gaussian, b.gaussian, REL_TOL, "extrusion K");
            assert_close(a.mean, b.mean, REL_TOL, "extrusion H");
        }
    }
    check_surface_invariance(
        &extrusion,
        &[(0.4, 0.2), (2.2, 0.7), (5.0, 0.9)],
    );

    let major = 5.0;
    let minor = 1.2;
    let profile_circle = Circle::with_x_axis(
        Point3::new(major, 0.0, 0.0),
        direction(Vector3::new(0.0, -1.0, 0.0)),
        Direction3::X,
        minor,
    )
    .unwrap();
    let axis = Axis3::new(Point3::ORIGIN, Direction3::Z);
    let revolution = RevolutionSurface::new(profile_circle, axis);
    let torus =
        Torus::with_x_axis(Point3::ORIGIN, Direction3::Z, Direction3::X, major, minor)
            .unwrap();
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = TAU * (j as f64 + 0.5) / 10.0;
            assert_point_close(
                revolution.eval(u, v),
                torus.eval(v, u),
                REL_TOL,
                "revolution eval",
            );
            let (du, dv) = revolution.first_derivatives(u, v);
            let (tdu, tdv) = torus.first_derivatives(v, u);
            assert_vector_close(du, tdv, REL_TOL, "revolution du");
            assert_vector_close(dv, tdu, REL_TOL, "revolution dv");
            let (duu, duv, dvv) = revolution.second_derivatives(u, v);
            let (tduu, tduv, tdvv) = torus.second_derivatives(v, u);
            assert_vector_close(duu, tdvv, REL_TOL, "revolution duu");
            assert_vector_close(duv, tduv, REL_TOL, "revolution duv");
            assert_vector_close(dvv, tduu, REL_TOL, "revolution dvv");
            let expected_normal = torus.normal(v, u).unwrap();
            assert_vector_close(
                revolution.normal(u, v).unwrap().as_vector(),
                -expected_normal.as_vector(),
                REL_TOL,
                "revolution normal",
            );
            let a = revolution.curvatures(u, v);
            let b = torus.curvatures(v, u);
            let expected = Curvatures::from_principal(
                -b.principal.0,
                -b.principal.1,
            );
            assert_close(a.principal.0, expected.principal.0, REL_TOL, "rev k_max");
            assert_close(a.principal.1, expected.principal.1, REL_TOL, "rev k_min");
            assert_close(a.gaussian, b.gaussian, REL_TOL, "rev K");
            assert_close(a.mean, -b.mean, REL_TOL, "rev H");
        }
    }
    check_surface_invariance(
        &revolution,
        &[(0.3, 0.2), (1.9, 1.1), (4.7, 3.4)],
    );
}

#[test]
fn offset_surface_matches_parallel_plane_and_sphere() {
    let plane = Plane::with_x_axis(
        Point3::new(1.0, -2.0, 0.5),
        Direction3::Z,
        Direction3::X,
    )
    .unwrap();
    let distance = 1.2;
    let plane_offset = OffsetSurface::new(plane, distance);
    for i in 0..10 {
        for j in 0..10 {
            let u = -2.0 + 4.0 * (i as f64 + 0.5) / 10.0;
            let v = -1.0 + 2.0 * (j as f64 + 0.5) / 10.0;
            assert_point_close(
                plane_offset.eval(u, v),
                plane.eval(u, v) + Direction3::Z.as_vector() * distance,
                REL_TOL,
                "offset plane eval",
            );
            let (du, dv) = plane_offset.first_derivatives(u, v);
            let (pdu, pdv) = plane.first_derivatives(u, v);
            assert_vector_close(du, pdu, REL_TOL, "offset plane du");
            assert_vector_close(dv, pdv, REL_TOL, "offset plane dv");
            let curvatures = plane_offset.curvatures(u, v);
            assert_eq!(curvatures.principal, (0.0, 0.0));
        }
    }

    let radius = 2.5;
    let sphere = Sphere::with_x_axis(
        Point3::new(0.5, -1.0, 2.0),
        direction(Vector3::new(1.0, 2.0, 3.0)),
        Direction3::X,
        radius,
    )
    .unwrap();
    let offset_distance = 0.75;
    let sphere_offset = OffsetSurface::new(sphere, offset_distance);
    let dilated = Sphere::with_x_axis(
        sphere.center,
        sphere.axis,
        sphere.x_axis,
        radius + offset_distance,
    )
    .unwrap();
    let scale = (radius + offset_distance) / radius;
    for i in 0..10 {
        for j in 0..10 {
            let u = TAU * (i as f64 + 0.5) / 10.0;
            let v = -1.3 + 2.6 * (j as f64 + 0.5) / 10.0;
            assert_point_close(
                sphere_offset.eval(u, v),
                dilated.eval(u, v),
                REL_TOL,
                "offset sphere eval",
            );
            let (du, dv) = sphere_offset.first_derivatives(u, v);
            let (sdu, sdv) = sphere.first_derivatives(u, v);
            assert_vector_close(du, sdu * scale, REL_TOL, "offset sphere du");
            assert_vector_close(dv, sdv * scale, REL_TOL, "offset sphere dv");
            let (duu, duv, dvv) = sphere_offset.second_derivatives(u, v);
            let (sduu, sduv, sdvv) = sphere.second_derivatives(u, v);
            assert_vector_close(
                duu,
                sduu * scale,
                REL_TOL,
                "offset sphere duu",
            );
            assert_vector_close(
                duv,
                sduv * scale,
                REL_TOL,
                "offset sphere duv",
            );
            assert_vector_close(
                dvv,
                sdvv * scale,
                REL_TOL,
                "offset sphere dvv",
            );
            assert_vector_close(
                sphere_offset.normal(u, v).unwrap().as_vector(),
                dilated.normal(u, v).unwrap().as_vector(),
                REL_TOL,
                "offset sphere normal",
            );
            let curvatures = sphere_offset.curvatures(u, v);
            assert_close(
                curvatures.principal.0,
                -1.0 / (radius + offset_distance),
                REL_TOL,
                "offset sphere k_max",
            );
            assert_close(
                curvatures.principal.1,
                -1.0 / (radius + offset_distance),
                REL_TOL,
                "offset sphere k_min",
            );
            assert_close(
                curvatures.gaussian,
                1.0 / ((radius + offset_distance) * (radius + offset_distance)),
                REL_TOL,
                "offset sphere K",
            );
            assert_close(
                curvatures.mean,
                -1.0 / (radius + offset_distance),
                REL_TOL,
                "offset sphere H",
            );
        }
    }
    check_surface_invariance(
        &sphere_offset,
        &[(0.3, 0.0), (1.4, 0.5), (4.2, -0.8)],
    );
}

// ---------------------------------------------------------------------------
// G7 parameter-space curves
// ---------------------------------------------------------------------------

#[test]
fn parameter_curve_line_and_bezier_match_surface_mapped_curves() {
    assert_eq!(PCURVE_CONSISTENCY_SAMPLES, 32);
    let plane = Plane::with_x_axis(
        Point3::new(1.0, -2.0, 0.5),
        Direction3::Z,
        Direction3::X,
    )
    .unwrap();
    let pcurve_line = ParameterCurve::line(
        Point2::new(0.5, -1.0),
        Point2::new(2.5, 3.0),
    );
    assert_eq!(pcurve_line.domain(), (0.0, 1.0));
    let start = plane.eval(0.5, -1.0);
    let end = plane.eval(2.5, 3.0);
    let line3 = Line::from_points(start, end).unwrap();
    let length = start.distance(end);
    let curve3 = TrimmedCurve::new(line3, 0.0, length);
    assert!(pcurve_consistent(&plane, &pcurve_line, &curve3));
    assert!(check_pcurve_consistency(&plane, &pcurve_line, &curve3).is_ok());
    assert!(pcurve_max_deviation(&plane, &pcurve_line, &curve3, 32) <= 1e-12);
    for i in 0..32 {
        let s = i as f64 / 31.0;
        let uv = pcurve_line.eval_normalized(s);
        let mapped = plane.eval(uv.x, uv.y);
        assert_point_close(
            mapped,
            curve3.eval_normalized(s),
            REL_TOL,
            "pcurve line mapping",
        );
    }

    let uv_controls = vec![
        Point2::new(-1.0, 0.0),
        Point2::new(0.0, 2.0),
        Point2::new(2.0, -1.0),
        Point2::new(3.0, 1.5),
    ];
    let pcurve_bezier = ParameterCurve::bezier(uv_controls.clone()).unwrap();
    let control3: Vec<Point3> = uv_controls
        .iter()
        .map(|uv| plane.eval(uv.x, uv.y))
        .collect();
    let bezier3 = BezierCurve::new(control3).unwrap();
    assert!(pcurve_consistent(&plane, &pcurve_bezier, &bezier3));
    assert!(pcurve_max_deviation(&plane, &pcurve_bezier, &bezier3, 32) <= 1e-12);

    let cubic_uv = vec![
        Point2::new(0.0, 0.0),
        Point2::new(1.0, 2.0),
        Point2::new(2.0, -1.0),
        Point2::new(3.0, 0.5),
    ];
    let pcurve_bspline = ParameterCurve::bspline(
        3,
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        cubic_uv.clone(),
    )
    .unwrap();
    assert_eq!(pcurve_bspline.domain(), (0.0, 1.0));
    let control3: Vec<Point3> = cubic_uv
        .iter()
        .map(|uv| plane.eval(uv.x, uv.y))
        .collect();
    let bspline3 = BSplineCurve::new(
        3,
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        control3,
    )
    .unwrap();
    assert!(pcurve_consistent(&plane, &pcurve_bspline, &bspline3));
    assert!(
        pcurve_max_deviation(&plane, &pcurve_bspline, &bspline3, 32) <= 1e-12
    );
}

#[test]
fn parameter_curve_arc_on_cylinder_and_mismatch_detection() {
    let radius = 2.0;
    let cylinder = Cylinder::with_x_axis(
        Point3::new(0.0, 0.0, 1.0),
        Direction3::Z,
        Direction3::X,
        radius,
    )
    .unwrap();
    let pcurve = ParameterCurve::line(
        Point2::new(0.0, 0.5),
        Point2::new(FRAC_PI_2, 0.5),
    );
    let circle = Circle::with_x_axis(
        Point3::new(0.0, 0.0, 1.5),
        Direction3::Z,
        Direction3::X,
        radius,
    )
    .unwrap();
    let arc = Arc::new(circle, 0.0, FRAC_PI_2);
    assert!(pcurve_consistent(&cylinder, &pcurve, &arc));
    assert!(pcurve_max_deviation(&cylinder, &pcurve, &arc, 32) <= 1e-12);
    for i in 0..32 {
        let s = i as f64 / 31.0;
        let uv = pcurve.eval_normalized(s);
        let mapped = cylinder.eval(uv.x, uv.y);
        assert_point_close(
            mapped,
            arc.eval_normalized(s),
            REL_TOL,
            "pcurve cylinder arc",
        );
    }

    let plane = Plane::with_x_axis(Point3::ORIGIN, Direction3::Z, Direction3::X).unwrap();
    let pcurve_line = ParameterCurve::line(Point2::new(0.0, 0.0), Point2::new(1.0, 0.0));
    let offset = 10.0 * CONFUSION_TOLERANCE_MM;
    let shifted_line = Line::new(
        plane.eval(0.0, 0.0) + Direction3::Z.as_vector() * offset,
        Direction3::X,
    );
    let trimmed_shifted = TrimmedCurve::new(shifted_line, 0.0, 1.0);
    let deviation = pcurve_max_deviation(&plane, &pcurve_line, &trimmed_shifted, 32);
    assert_close(deviation, offset, 1e-9, "pcurve mismatch deviation");
    assert!(!pcurve_consistent(&plane, &pcurve_line, &trimmed_shifted));
    let error = check_pcurve_consistency(&plane, &pcurve_line, &trimmed_shifted)
        .expect_err("shifted curve must fail");
    assert_close(error, offset, 1e-9, "pcurve mismatch error");
    assert!(check_pcurve_consistency_with_tolerance(
        &plane,
        &pcurve_line,
        &trimmed_shifted,
        2.0 * offset,
    )
    .is_ok());
    assert!(!pcurve_consistent_with_tolerance(
        &plane,
        &pcurve_line,
        &trimmed_shifted,
        0.5 * offset,
    ));
}
