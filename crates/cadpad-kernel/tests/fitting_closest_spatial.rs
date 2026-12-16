use std::f64::consts::{PI, TAU};

use cadpad_kernel::closest::{
    closest_point_on_curve, closest_point_on_surface,
};
use cadpad_kernel::curves::{
    BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Line,
};
use cadpad_kernel::fitting::{
    Parameterization, approximate_bspline, approximate_bspline_2d,
    approximate_bspline_with, interpolate_bspline, interpolate_bspline_2d,
    interpolate_bspline_with,
};
use cadpad_kernel::math::{
    Aabb3, Direction3, Point2, Point3, Transform3, Vector3,
};
use cadpad_kernel::spatial::{
    Bvh, aabb_distance, aabb_overlap, default_spatial_tolerance, expand_aabb,
    point_aabb_distance,
};
use cadpad_kernel::surfaces::{
    Cone, Cylinder, NurbsSurface, Plane, Sphere, Surface, Torus,
};
use cadpad_kernel::tolerance::{CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};

// ---------------------------------------------------------------------------
// Shared deterministic helpers
// ---------------------------------------------------------------------------

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }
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

fn clamped_knots(control_count: usize, degree: usize) -> Vec<f64> {
    let interior = control_count - degree - 1;
    let mut knots = vec![0.0; control_count + degree + 1];
    for index in 0..=degree {
        knots[index] = 0.0;
        knots[control_count + index] = 1.0;
    }
    for j in 1..=interior {
        knots[degree + j] = j as f64 / (interior + 1) as f64;
    }
    knots
}

// ---------------------------------------------------------------------------
// G3: fitting
// ---------------------------------------------------------------------------

fn make_known_bspline(case: usize) -> BSplineCurve {
    let degree = 2 + (case % 3);
    let control_count = degree + 3 + (case % 4);
    let knots = clamped_knots(control_count, degree);
    let phase = 0.41 * case as f64;
    let control_points: Vec<Point3> = (0..control_count)
        .map(|index| {
            let s = index as f64 / (control_count - 1) as f64;
            Point3::new(
                3.0 * s + (2.0 * s + phase).sin() * 0.8,
                (2.5 * s + phase * 0.7).cos() * 1.3 + 2.0 * s,
                (3.0 * s + phase * 0.3).sin() * 0.9,
            )
        })
        .collect();
    BSplineCurve::new(degree, knots, control_points).expect("valid known bspline")
}

fn test_parameters(points: &[Point3], parameterization: Parameterization) -> Vec<f64> {
    let count = points.len();
    let mut parameters = vec![0.0; count];
    match parameterization {
        Parameterization::Uniform => {
            for (index, value) in parameters.iter_mut().enumerate() {
                *value = index as f64 / (count - 1) as f64;
            }
        }
        Parameterization::ChordLength | Parameterization::Centripetal => {
            let mut accumulated = 0.0;
            for index in 1..count {
                let chord = points[index].distance(points[index - 1]);
                accumulated += if parameterization == Parameterization::Centripetal {
                    chord.sqrt()
                } else {
                    chord
                };
                parameters[index] = accumulated;
            }
            for value in &mut parameters {
                *value /= accumulated;
            }
        }
    }
    parameters
}

#[test]
fn interpolates_samples_of_known_bsplines_twenty_cases() {
    let parameterizations = [
        Parameterization::Uniform,
        Parameterization::ChordLength,
        Parameterization::Centripetal,
    ];
    for case in 0..20 {
        let known = make_known_bspline(case);
        let degree = known.degree();
        let sample_count = (degree + 8).max(12) + (case % 3);
        let sample_parameters: Vec<f64> = (0..sample_count)
            .map(|index| {
                let s = index as f64 / (sample_count - 1) as f64;
                0.5 * (1.0 - (PI * s).cos())
            })
            .collect();
        let samples: Vec<Point3> = sample_parameters
            .iter()
            .map(|&parameter| known.eval(parameter))
            .collect();
        let parameterization = parameterizations[case % parameterizations.len()];
        let curve = interpolate_bspline_with(&samples, degree, parameterization)
            .unwrap_or_else(|| panic!("case {case}: interpolation failed"));
        assert_eq!(curve.degree(), degree, "case {case}: degree");
        assert_eq!(
            curve.control_points().len(),
            samples.len(),
            "case {case}: control count"
        );
        assert_eq!(curve.domain(), (0.0, 1.0), "case {case}: domain");
        let data_parameters = test_parameters(&samples, parameterization);
        let max_error = samples
            .iter()
            .zip(&data_parameters)
            .map(|(point, &parameter)| curve.eval(parameter).distance(*point))
            .fold(0.0_f64, f64::max);
        assert!(
            max_error <= 1e-8,
            "case {case}: interpolation residual {max_error:e}"
        );
        assert!(
            curve.eval(0.0).distance(samples[0]) <= 1e-8,
            "case {case}: start point"
        );
        assert!(
            curve.eval(1.0).distance(samples[samples.len() - 1]) <= 1e-8,
            "case {case}: end point"
        );
    }

    // Wrapper uses centripetal parameterization.
    let known = make_known_bspline(7);
    let samples: Vec<Point3> = (0..15)
        .map(|index| known.eval(index as f64 / 14.0))
        .collect();
    let curve = interpolate_bspline(&samples, 3).expect("default interpolation");
    let parameters = test_parameters(&samples, Parameterization::Centripetal);
    let max_error = samples
        .iter()
        .zip(&parameters)
        .map(|(point, &parameter)| curve.eval(parameter).distance(*point))
        .fold(0.0_f64, f64::max);
    assert!(max_error <= 1e-8, "default interpolation residual {max_error:e}");

    let points_2d: Vec<Point2> = (0..8)
        .map(|index| {
            let x = index as f64;
            Point2::new(x, x * x * 0.25)
        })
        .collect();
    let curve_2d = interpolate_bspline_2d(&points_2d, 2).expect("2d interpolation");
    let lifted: Vec<Point3> = points_2d
        .iter()
        .map(|point| Point3::new(point.x, point.y, 0.0))
        .collect();
    let params_2d = test_parameters(&lifted, Parameterization::Centripetal);
    for (point, parameter) in points_2d.iter().zip(params_2d) {
        let evaluated = curve_2d.eval(parameter);
        assert!(evaluated.z.abs() <= 1e-12, "2d interpolation must stay in z=0");
        assert!(
            evaluated.distance(Point3::new(point.x, point.y, 0.0)) <= 1e-8,
            "2d interpolation residual"
        );
    }
}

#[test]
fn approximate_bspline_meets_requested_tolerance_twenty_cases() {
    let tolerances = [2e-2, 1e-2, 5e-3, 3e-3];
    for case in 0..20 {
        let known = make_known_bspline(case);
        let sample_count = 16 + (case % 7);
        let samples: Vec<Point3> = (0..sample_count)
            .map(|index| {
                let s = index as f64 / (sample_count - 1) as f64;
                let parameter = 0.5 * (1.0 - (PI * s).cos());
                known.eval(parameter)
            })
            .collect();
        let degree = if case % 4 == 3 { 2 } else { 3 };
        let tolerance = tolerances[case % tolerances.len()];
        let curve = approximate_bspline(&samples, degree, tolerance)
            .unwrap_or_else(|| panic!("case {case}: approximation failed at {tolerance:e}"));
        assert_eq!(curve.degree(), degree, "case {case}: degree");
        let control_count = curve.control_points().len();
        assert!(
            control_count > degree && control_count <= samples.len(),
            "case {case}: control count {control_count}"
        );
        let parameters = test_parameters(&samples, Parameterization::ChordLength);
        let max_error = samples
            .iter()
            .zip(&parameters)
            .map(|(point, &parameter)| curve.eval(parameter).distance(*point))
            .fold(0.0_f64, f64::max);
        assert!(
            max_error <= tolerance + 1e-12,
            "case {case}: max error {max_error:e} exceeds tolerance {tolerance:e}"
        );
    }

    // Explicit parameterization and 2D wrapper.
    let known = make_known_bspline(11);
    let samples: Vec<Point3> = (0..20)
        .map(|index| {
            let s = index as f64 / 19.0;
            known.eval(0.5 * (1.0 - (PI * s).cos()))
        })
        .collect();
    let tolerance = 1e-2;
    let curve = approximate_bspline_with(
        &samples,
        3,
        tolerance,
        Parameterization::Uniform,
    )
    .expect("uniform approximation");
    let uniform_parameters = test_parameters(&samples, Parameterization::Uniform);
    let max_error = samples
        .iter()
        .zip(&uniform_parameters)
        .map(|(point, &parameter)| curve.eval(parameter).distance(*point))
        .fold(0.0_f64, f64::max);
    assert!(max_error <= tolerance + 1e-12, "uniform approximation error {max_error:e}");

    let points_2d: Vec<Point2> = samples
        .iter()
        .map(|point| Point2::new(point.x, point.y))
        .collect();
    let curve_2d = approximate_bspline_2d(&points_2d, 3, 5e-2).expect("2d approximation");
    let lifted: Vec<Point3> = points_2d
        .iter()
        .map(|point| Point3::new(point.x, point.y, 0.0))
        .collect();
    let params_2d = test_parameters(&lifted, Parameterization::ChordLength);
    let error_2d = lifted
        .iter()
        .zip(&params_2d)
        .map(|(point, &parameter)| curve_2d.eval(parameter).distance(*point))
        .fold(0.0_f64, f64::max);
    assert!(error_2d <= 5e-2 + 1e-12, "2d approximation error {error_2d:e}");
}

#[test]
fn fitting_rejects_pathological_inputs() {
    assert!(interpolate_bspline(&[], 2).is_none());
    assert!(interpolate_bspline(&[Point3::ORIGIN], 1).is_none());
    let two = [Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0)];
    assert!(interpolate_bspline(&two, 0).is_none());
    assert!(interpolate_bspline(&two, 2).is_none());
    let duplicate = [Point3::ORIGIN, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0)];
    assert!(interpolate_bspline(&duplicate, 1).is_none());
    let non_finite = [
        Point3::ORIGIN,
        Point3::new(f64::NAN, 0.0, 0.0),
        Point3::new(1.0, 0.0, 0.0),
    ];
    assert!(interpolate_bspline(&non_finite, 1).is_none());

    let line = [
        Point3::ORIGIN,
        Point3::new(1.0, 0.0, 0.0),
        Point3::new(2.0, 1.0, 0.0),
        Point3::new(3.0, 0.0, 0.0),
    ];
    assert!(approximate_bspline(&line, 2, 0.0).is_none());
    assert!(approximate_bspline(&line, 2, -1.0).is_none());
    assert!(approximate_bspline(&line, 2, f64::NAN).is_none());
    assert!(approximate_bspline(&line, 2, f64::INFINITY).is_none());
    assert!(approximate_bspline(&line, 5, 0.1).is_none());
    assert!(approximate_bspline(&duplicate, 1, 0.1).is_none());

    // Two points at degree one produce an exact line segment.
    let line_curve = interpolate_bspline(&two, 1).expect("degree one interpolation");
    assert_eq!(line_curve.control_points().len(), 2);
    assert_eq!(line_curve.domain(), (0.0, 1.0));
    assert!(line_curve.eval(0.0).distance(two[0]) <= 1e-12);
    assert!(line_curve.eval(1.0).distance(two[1]) <= 1e-12);
    let approx_line = approximate_bspline(&two, 1, 1e-6).expect("degree one approximation");
    assert!(approx_line.eval(0.5).distance(Point3::new(0.5, 0.0, 0.0)) <= 1e-12);
}

// ---------------------------------------------------------------------------
// G4: closest point on curves and surfaces
// ---------------------------------------------------------------------------

fn golden_min<F: Fn(f64) -> f64>(function: &F, mut low: f64, mut high: f64, iterations: usize) -> f64 {
    if high <= low {
        return low;
    }
    let phi = 0.5 * (5.0_f64.sqrt() - 1.0);
    let mut left = high - phi * (high - low);
    let mut right = low + phi * (high - low);
    let mut left_value = function(left);
    let mut right_value = function(right);
    for _ in 0..iterations {
        if left_value <= right_value {
            high = right;
            right = left;
            right_value = left_value;
            left = high - phi * (high - low);
            left_value = function(left);
        } else {
            low = left;
            left = right;
            left_value = right_value;
            right = low + phi * (high - low);
            right_value = function(right);
        }
    }
    0.5 * (low + high)
}

fn brute_curve_distance<C: Curve>(curve: &C, query: Point3) -> f64 {
    let (start, end) = curve.domain();
    let count = 4000usize;
    let mut parameters = Vec::with_capacity(count + 1);
    let mut values = Vec::with_capacity(count + 1);
    for index in 0..=count {
        let parameter = start + (end - start) * (index as f64 / count as f64);
        parameters.push(parameter);
        values.push(curve.eval(parameter).distance(query));
    }
    let mut minima: Vec<(f64, usize)> = Vec::new();
    for index in 0..=count {
        let left = if index > 0 {
            values[index - 1]
        } else {
            f64::INFINITY
        };
        let right = if index < count {
            values[index + 1]
        } else {
            f64::INFINITY
        };
        if values[index] <= left && values[index] <= right {
            minima.push((values[index], index));
        }
    }
    minima.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best = values[0].min(values[count]);
    for &(_, index) in minima.iter().take(8) {
        let low = if index == 0 {
            parameters[0]
        } else {
            parameters[index - 1]
        };
        let high = if index == count {
            parameters[count]
        } else {
            parameters[index + 1]
        };
        if high > low {
            let parameter = golden_min(
                &|parameter| curve.eval(parameter).distance(query),
                low,
                high,
                80,
            );
            best = best.min(curve.eval(parameter).distance(query));
        }
    }
    best
}

fn check_curve_closest<C: Curve>(curve: &C, query: Point3, label: &str) {
    let result = closest_point_on_curve(curve, query)
        .unwrap_or_else(|| panic!("{label}: no closest point"));
    let brute = brute_curve_distance(curve, query);
    assert!(
        (result.distance - brute).abs() <= 1e-9,
        "{label}: distance {} vs brute {brute}",
        result.distance
    );
    assert!(
        (result.distance - result.point.distance(query)).abs() <= 1e-9,
        "{label}: inconsistent distance"
    );
    let evaluated = curve.eval(result.parameter);
    assert!(
        evaluated.distance(result.point) <= 1e-9,
        "{label}: point is not curve(parameter)"
    );
    assert!(
        (curve.domain().0 <= result.parameter && result.parameter <= curve.domain().1),
        "{label}: parameter outside domain"
    );
}

#[test]
fn closest_curve_matches_dense_brute_force_and_multiple_minima() {
    // Line (unbounded): compare against the closed-form projection.
    let line = Line::from_points(Point3::new(1.0, 2.0, 3.0), Point3::new(4.0, 6.0, 3.0))
        .expect("line");
    for query in [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, -4.0, 8.0),
        Point3::new(2.0, 4.0, 3.0),
    ] {
        let result = closest_point_on_curve(&line, query).expect("line closest");
        let direction = line.direction.as_vector();
        let expected_parameter = (query - line.origin).dot(direction);
        let expected_point = line.point_at(expected_parameter);
        assert!(
            (result.distance - expected_point.distance(query)).abs() <= 1e-9,
            "line distance"
        );
        assert!(
            (result.parameter - expected_parameter).abs() <= 1e-9,
            "line parameter"
        );
        assert!(result.point.distance(expected_point) <= 1e-9, "line point");
    }

    let circle = Circle::with_x_axis(
        Point3::new(1.0, 2.0, 0.0),
        Direction3::Z,
        Direction3::X,
        2.5,
    )
    .expect("circle");
    for (index, query) in [
        Point3::new(1.0, 2.0, 0.0), // every point on the circle is a minimum
        Point3::new(9.0, 2.0, 0.0),
        Point3::new(1.0, 2.0, 7.0), // axial point: continuum of minima
        Point3::new(1.4, 2.2, 0.5),
    ]
    .into_iter()
    .enumerate()
    {
        check_curve_closest(&circle, query, &format!("circle[{index}]"));
    }

    let arc = circle.arc(0.25, 2.0);
    for (index, query) in [
        Point3::new(1.0, 2.0, 0.0),
        Point3::new(4.0, 5.0, 1.0),
        Point3::new(-2.0, 1.0, 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        check_curve_closest(&arc, query, &format!("arc[{index}]"));
    }

    let ellipse = Ellipse::with_x_axis(
        Point3::new(0.0, 0.0, 0.0),
        Direction3::Z,
        Direction3::X,
        4.0,
        1.5,
    )
    .expect("ellipse");
    for (index, query) in [
        Point3::new(0.0, 0.0, 0.0), // two symmetric minima on the minor axis
        Point3::new(6.0, 0.0, 0.0),
        Point3::new(0.0, 0.0, 2.0), // two symmetric minima out of plane
        Point3::new(0.4, -0.3, 0.1),
    ]
    .into_iter()
    .enumerate()
    {
        check_curve_closest(&ellipse, query, &format!("ellipse[{index}]"));
    }

    let bezier = BezierCurve::new(vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 2.5, 0.5),
        Point3::new(2.0, -2.5, -0.5),
        Point3::new(3.0, 0.0, 0.0),
    ])
    .expect("bezier");
    for (index, query) in [
        Point3::new(1.5, 0.0, 0.0),
        Point3::new(1.5, 3.0, 1.0),
        Point3::new(-1.0, -1.0, 1.0),
        Point3::new(4.0, 0.1, 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        check_curve_closest(&bezier, query, &format!("bezier[{index}]"));
    }

    let control_points: Vec<Point3> = [-2.0_f64, -1.3, -0.7, 0.0, 0.7, 1.3, 2.0]
        .iter()
        .map(|&x| Point3::new(x, x * x, 0.15 * x))
        .collect();
    let bspline = BSplineCurve::new(
        3,
        clamped_knots(control_points.len(), 3),
        control_points,
    )
    .expect("bspline");
    for (index, query) in [
        Point3::new(0.0, 2.0, 0.0), // two symmetric minima on the U-shaped curve
        Point3::new(0.0, 8.0, 2.0),
        Point3::new(2.5, 1.0, -1.0),
        Point3::new(-1.9, 0.2, 0.3),
    ]
    .into_iter()
    .enumerate()
    {
        check_curve_closest(&bspline, query, &format!("bspline[{index}]"));
    }
}

fn brute_surface_distance<S: Surface>(
    surface: &S,
    query: Point3,
    u_range: (f64, f64),
    v_range: (f64, f64),
    grid: usize,
) -> f64 {
    let distance = |u: f64, v: f64| surface.eval(u, v).distance(query);
    let mut values = vec![vec![f64::INFINITY; grid + 1]; grid + 1];
    for (i, row) in values.iter_mut().enumerate() {
        let u = u_range.0 + (u_range.1 - u_range.0) * (i as f64 / grid as f64);
        for (j, value) in row.iter_mut().enumerate() {
            let v = v_range.0 + (v_range.1 - v_range.0) * (j as f64 / grid as f64);
            *value = distance(u, v);
        }
    }
    let mut best = f64::INFINITY;
    let mut minima: Vec<(f64, usize, usize)> = Vec::new();
    for i in 0..=grid {
        for j in 0..=grid {
            let value = values[i][j];
            best = best.min(value);
            let mut is_minimum = true;
            for di in -1_i32..=1 {
                for dj in -1_i32..=1 {
                    if di == 0 && dj == 0 {
                        continue;
                    }
                    let ni = i as i32 + di;
                    let nj = j as i32 + dj;
                    if ni < 0 || nj < 0 || ni > grid as i32 || nj > grid as i32 {
                        continue;
                    }
                    if values[ni as usize][nj as usize] < value {
                        is_minimum = false;
                        break;
                    }
                }
                if !is_minimum {
                    break;
                }
            }
            if is_minimum {
                minima.push((value, i, j));
            }
        }
    }
    minima.sort_by(|a, b| a.0.total_cmp(&b.0));
    let step_u = (u_range.1 - u_range.0) / grid as f64;
    let step_v = (v_range.1 - v_range.0) / grid as f64;
    for &(_, i, j) in minima.iter().take(6) {
        let mut u = u_range.0 + (u_range.1 - u_range.0) * (i as f64 / grid as f64);
        let mut v = v_range.0 + (v_range.1 - v_range.0) * (j as f64 / grid as f64);
        for _ in 0..25 {
            let low_u = (u - step_u).max(u_range.0);
            let high_u = (u + step_u).min(u_range.1);
            if high_u > low_u {
                u = golden_min(&|value| distance(value, v), low_u, high_u, 50);
            }
            let low_v = (v - step_v).max(v_range.0);
            let high_v = (v + step_v).min(v_range.1);
            if high_v > low_v {
                v = golden_min(&|value| distance(u, value), low_v, high_v, 50);
            }
        }
        best = best.min(distance(u, v));
    }
    best
}

fn check_surface_closest<S: Surface>(
    surface: &S,
    query: Point3,
    u_range: (f64, f64),
    v_range: (f64, f64),
    grid: usize,
    label: &str,
) {
    let result = closest_point_on_surface(surface, query)
        .unwrap_or_else(|| panic!("{label}: no closest point"));
    let brute = brute_surface_distance(surface, query, u_range, v_range, grid);
    assert!(
        (result.distance - brute).abs() <= 1e-9,
        "{label}: distance {} vs brute {brute}",
        result.distance
    );
    assert!(
        (result.distance - result.point.distance(query)).abs() <= 1e-9,
        "{label}: inconsistent distance"
    );
    let evaluated = surface.eval(result.u, result.v);
    assert!(
        evaluated.distance(result.point) <= 1e-9,
        "{label}: point is not surface(u, v)"
    );
}

#[test]
fn closest_surface_matches_dense_brute_force_and_multiple_minima() {
    // Plane (unbounded): compare in a window centered on the exact projection.
    let plane = Plane::with_x_axis(
        Point3::new(1.0, -2.0, 3.0),
        Direction3::Z,
        Direction3::X,
    )
    .expect("plane");
    for (index, query) in [
        Point3::new(2.0, 4.0, 9.0),
        Point3::new(-5.0, 1.0, -3.0),
        Point3::new(1.0, -2.0, 3.0),
    ]
    .into_iter()
    .enumerate()
    {
        let offset = query - plane.origin;
        let u0 = offset.dot(plane.x_axis.as_vector());
        let v0 = offset.dot(plane.y_axis());
        check_surface_closest(
            &plane,
            query,
            (u0 - 4.0, u0 + 4.0),
            (v0 - 4.0, v0 + 4.0),
            48,
            &format!("plane[{index}]"),
        );
        let result = closest_point_on_surface(&plane, query).expect("plane result");
        let expected_distance = offset.dot(plane.normal.as_vector()).abs();
        assert!(
            (result.distance - expected_distance).abs() <= 1e-9,
            "plane[{index}] analytic distance"
        );
    }

    let cylinder = Cylinder::with_x_axis(
        Point3::new(1.0, 2.0, 3.0),
        Direction3::Z,
        Direction3::X,
        2.0,
    )
    .expect("cylinder");
    for (index, query) in [
        Point3::new(1.0, 2.0, 4.0), // axis inside: continuum of minima
        Point3::new(8.0, 2.0, 5.0),
        Point3::new(1.5, 2.3, 10.0),
        Point3::new(-3.0, -4.0, -2.0),
    ]
    .into_iter()
    .enumerate()
    {
        let axial = (query - cylinder.origin).dot(cylinder.axis.as_vector());
        check_surface_closest(
            &cylinder,
            query,
            (0.0, TAU),
            (axial - 4.0, axial + 4.0),
            48,
            &format!("cylinder[{index}]"),
        );
    }

    let cone = Cone::with_x_axis(
        Point3::new(0.0, 0.0, 0.0),
        Direction3::Z,
        Direction3::X,
        0.5,
    )
    .expect("cone");
    for (index, query) in [
        Point3::new(0.0, 0.0, 5.0),
        Point3::new(3.0, 1.0, 4.0),
        Point3::new(-2.0, 0.5, 1.0),
    ]
    .into_iter()
    .enumerate()
    {
        let axial = (query - cone.apex).dot(cone.axis.as_vector());
        let upper = (axial + 8.0).max(10.0);
        check_surface_closest(
            &cone,
            query,
            (0.0, TAU),
            (0.0, upper),
            48,
            &format!("cone[{index}]"),
        );
    }

    let sphere = Sphere::with_x_axis(
        Point3::new(1.0, -2.0, 3.0),
        Direction3::Z,
        Direction3::X,
        5.0,
    )
    .expect("sphere");
    for (index, query) in [
        Point3::new(1.0, -2.0, 3.0), // center: every surface point is a minimum
        Point3::new(9.0, -2.0, 3.0),
        Point3::new(1.0, -2.0, 12.0), // closest point at the north pole
        Point3::new(-2.0, 1.0, 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        let ((u0, u1), (v0, v1)) = sphere.domain();
        check_surface_closest(
            &sphere,
            query,
            (u0, u1),
            (v0, v1),
            48,
            &format!("sphere[{index}]"),
        );
    }

    let torus = Torus::with_x_axis(
        Point3::new(0.0, 0.0, 0.0),
        Direction3::Z,
        Direction3::X,
        4.0,
        1.5,
    )
    .expect("torus");
    for (index, query) in [
        Point3::new(0.0, 0.0, 0.0), // continuum: inner equator
        Point3::new(0.0, 0.0, 3.0), // continuum in u
        Point3::new(7.0, 0.0, 2.0),
        Point3::new(1.0, 0.0, 0.5),
        Point3::new(5.0, 3.0, 2.0),
    ]
    .into_iter()
    .enumerate()
    {
        let ((u0, u1), (v0, v1)) = torus.domain();
        check_surface_closest(
            &torus,
            query,
            (u0, u1),
            (v0, v1),
            48,
            &format!("torus[{index}]"),
        );
    }
}

fn wavy_nurbs(weights: Option<Vec<Vec<f64>>>) -> NurbsSurface {
    let control_count = 5usize;
    let degree = 3usize;
    let knots = clamped_knots(control_count, degree);
    let mut control_points = Vec::new();
    for i in 0..control_count {
        let mut row = Vec::new();
        let u = i as f64 / (control_count - 1) as f64;
        for j in 0..control_count {
            let v = j as f64 / (control_count - 1) as f64;
            let x = u * 2.0 - 1.0;
            let y = v * 2.0 - 1.0;
            let z = 0.65 * (PI * u * 2.0).sin() * (PI * v * 2.0).cos()
                + 0.35 * (2.0 * PI * u).cos() * (PI * v).sin();
            row.push(Point3::new(x, y, z));
        }
        control_points.push(row);
    }
    match weights {
        None => NurbsSurface::new(
            degree,
            degree,
            knots.clone(),
            knots,
            control_points,
        )
        .expect("nurbs surface"),
        Some(weights) => {
            NurbsSurface::rational(
                degree,
                degree,
                knots.clone(),
                knots,
                control_points,
                weights,
            )
            .expect("rational nurbs surface")
        }
    }
}

#[test]
fn closest_nurbs_surfaces_match_dense_brute_force() {
    let nurbs = wavy_nurbs(None);
    for (index, query) in [
        Point3::new(0.0, 0.0, 2.0),
        Point3::new(0.3, -0.4, -1.5),
        Point3::new(0.7, 0.6, 1.0),
        Point3::new(-1.2, 0.8, 0.2),
    ]
    .into_iter()
    .enumerate()
    {
        check_surface_closest(
            &nurbs,
            query,
            (0.0, 1.0),
            (0.0, 1.0),
            36,
            &format!("nurbs[{index}]"),
        );
    }

    let weights: Vec<Vec<f64>> = (0..5)
        .map(|i| {
            (0..5)
                .map(|j| 1.0 + 0.35 * ((i * 3 + j * 5) % 4) as f64)
                .collect()
        })
        .collect();
    let rational = wavy_nurbs(Some(weights));
    for (index, query) in [
        Point3::new(0.1, 0.2, 1.8),
        Point3::new(-0.4, 0.5, -0.8),
    ]
    .into_iter()
    .enumerate()
    {
        check_surface_closest(
            &rational,
            query,
            (0.0, 1.0),
            (0.0, 1.0),
            36,
            &format!("rational nurbs[{index}]"),
        );
    }
}

#[test]
fn closest_points_are_invariant_under_rigid_motions() {
    let motions = rigid_motions();

    let curve = BezierCurve::new(vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 2.0, 0.7),
        Point3::new(2.0, -1.5, 0.2),
        Point3::new(3.2, 0.4, 1.1),
    ])
    .expect("bezier");
    let query = Point3::new(1.2, 2.4, 1.8);
    let base = closest_point_on_curve(&curve, query).expect("base curve closest");
    for (motion_index, motion) in motions.iter().enumerate() {
        let moved_curve = curve.transformed(motion);
        let moved_query = motion.transform_point(query);
        let result = closest_point_on_curve(&moved_curve, moved_query)
            .expect("moved curve closest");
        assert!(
            (result.distance - base.distance).abs() <= 1e-8,
            "curve motion {motion_index}: distance {} vs {}",
            result.distance,
            base.distance
        );
        assert!(
            result.point.distance(motion.transform_point(base.point)) <= 1e-8,
            "curve motion {motion_index}: closest point not moved rigidly"
        );
    }

    let surface = Torus::with_x_axis(
        Point3::new(0.0, 0.0, 0.0),
        Direction3::Z,
        Direction3::X,
        4.0,
        1.5,
    )
    .expect("torus");
    let surface_query = Point3::new(6.5, 1.5, 2.0);
    let base_surface =
        closest_point_on_surface(&surface, surface_query).expect("base surface closest");
    for (motion_index, motion) in motions.iter().enumerate() {
        let moved_surface = surface.transformed(motion);
        let moved_query = motion.transform_point(surface_query);
        let result = closest_point_on_surface(&moved_surface, moved_query)
            .expect("moved surface closest");
        assert!(
            (result.distance - base_surface.distance).abs() <= 1e-8,
            "surface motion {motion_index}: distance {} vs {}",
            result.distance,
            base_surface.distance
        );
        assert!(
            result
                .point
                .distance(motion.transform_point(base_surface.point))
                <= 1e-8,
            "surface motion {motion_index}: closest point not moved rigidly"
        );
    }
}

// ---------------------------------------------------------------------------
// G8: BVH spatial index
// ---------------------------------------------------------------------------

fn random_box(rng: &mut Lcg, center_range: f64, size_range: (f64, f64)) -> Aabb3 {
    let center = Point3::new(
        rng.range(-center_range, center_range),
        rng.range(-center_range, center_range),
        rng.range(-center_range, center_range),
    );
    let half = (0..3)
        .map(|_| 0.5 * rng.range(size_range.0, size_range.1))
        .collect::<Vec<_>>();
    Aabb3::from_min_max(
        Point3::new(center.x - half[0], center.y - half[1], center.z - half[2]),
        Point3::new(center.x + half[0], center.y + half[1], center.z + half[2]),
    )
    .expect("valid box")
}

fn exhaustive_overlapping_pairs(boxes: &[Aabb3], tolerance: f64) -> Vec<(usize, usize)> {
    let expanded: Vec<Aabb3> = boxes
        .iter()
        .map(|bounds| expand_aabb(*bounds, tolerance))
        .collect();
    let mut pairs = Vec::new();
    for i in 0..boxes.len() {
        if expanded[i].is_empty() {
            continue;
        }
        for j in (i + 1)..boxes.len() {
            if expanded[j].is_empty() {
                continue;
            }
            if aabb_overlap(expanded[i], expanded[j]) {
                pairs.push((i, j));
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

#[test]
fn bvh_overlapping_pairs_match_exhaustive_on_random_collections() {
    let mut rng = Lcg::new(0x1234_5678_9ABC_DEF0);
    let mut boxes = Vec::new();
    // A few overlapping clusters plus scattered boxes.
    for cluster in 0..6 {
        let center = Point3::new(
            cluster as f64 * 12.0,
            (cluster % 3) as f64 * 9.0,
            (cluster % 2) as f64 * 7.0,
        );
        for _ in 0..12 {
            let size = (0..3).map(|_| rng.range(0.5, 4.0)).collect::<Vec<_>>();
            let offset = Vector3::new(
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
            );
            let min = center + offset;
            boxes.push(
                Aabb3::from_min_max(
                    min,
                    Point3::new(min.x + size[0], min.y + size[1], min.z + size[2]),
                )
                .unwrap(),
            );
        }
    }
    for _ in 0..80 {
        boxes.push(random_box(&mut rng, 40.0, (0.2, 5.0)));
    }

    let tolerance = default_spatial_tolerance();
    assert_eq!(tolerance, LINEAR_TOLERANCE_MM.max(CONFUSION_TOLERANCE_MM));
    let bvh = Bvh::build(&boxes);
    assert_eq!(bvh.len(), boxes.len());
    assert_eq!(bvh.tolerance(), tolerance);
    assert!(bvh.node_count() > 0);
    assert!(bvh.depth() >= 1);

    let (pairs, stats) = bvh.overlapping_pairs_with_stats();
    let expected = exhaustive_overlapping_pairs(&boxes, tolerance);
    assert_eq!(pairs, expected, "BVH pairs differ from exhaustive search");
    assert_eq!(stats.pairs_found, pairs.len());
    assert!(stats.nodes_visited > 0);
    assert!(stats.leaf_pairs_tested >= pairs.len());
    println!(
        "BVH pair query: boxes={} nodes={} depth={} nodes_visited={} leaf_pairs_tested={} pairs={}",
        boxes.len(),
        bvh.node_count(),
        bvh.depth(),
        stats.nodes_visited,
        stats.leaf_pairs_tested,
        pairs.len()
    );

    let mut query_nodes_visited = 0usize;
    for _ in 0..32 {
        let query = random_box(&mut rng, 42.0, (0.5, 8.0));
        let (hits, query_stats) = bvh.query_box_with_stats(query);
        let mut expected_hits = Vec::new();
        for (index, bounds) in boxes.iter().enumerate() {
            if aabb_overlap(expand_aabb(*bounds, tolerance), query) {
                expected_hits.push(index);
            }
        }
        assert_eq!(hits, expected_hits, "query_box differs from exhaustive");
        assert!(query_stats.nodes_visited > 0);
        query_nodes_visited += query_stats.nodes_visited;
    }
    println!(
        "BVH 32 box queries total nodes_visited={query_nodes_visited} tree_nodes={}",
        bvh.node_count()
    );
}

#[test]
fn bvh_expanded_bounds_retain_near_tolerance_pairs_and_transforms() {
    let tolerance = default_spatial_tolerance();

    // Two boxes separated by less than the tolerance must be reported.
    let first = Aabb3::from_min_max(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)).unwrap();
    let gap = 0.9 * tolerance;
    let second = Aabb3::from_min_max(
        Point3::new(1.0 + gap, 0.25, 0.25),
        Point3::new(2.0 + gap, 1.25, 1.25),
    )
    .unwrap();
    let bvh = Bvh::build(&[first, second]);
    assert!(
        bvh.overlapping_pairs().contains(&(0, 1)),
        "box pair within tolerance must be reported"
    );
    assert!(
        aabb_distance(first, second) <= tolerance,
        "fixture distance is within tolerance"
    );

    // Random boxes with several touching/near pairs; check the exact tolerance
    // predicate is a subset of the expanded-BVH pairs, then also test the
    // same collection after rigid transforms.
    let mut rng = Lcg::new(0xDEAD_BEEF_CAFE_1234);
    let mut boxes = Vec::new();
    for _ in 0..70 {
        boxes.push(random_box(&mut rng, 30.0, (0.3, 5.0)));
    }
    // Add exact-copy translated boxes so overlapping within tolerance is common.
    for _ in 0..18 {
        let base = random_box(&mut rng, 30.0, (0.3, 3.0));
        let shift = Vector3::new(
            rng.range(0.0, 2.0 * tolerance),
            rng.range(-0.5 * tolerance, 0.5 * tolerance),
            0.0,
        );
        boxes.push(base);
        boxes.push(Aabb3::from_min_max(base.min + shift, base.max + shift).unwrap());
    }

    for (motion_index, motion) in rigid_motions().iter().enumerate() {
        let moved_boxes: Vec<Aabb3> = boxes
            .iter()
            .map(|bounds| motion.transform_aabb(bounds))
            .collect();
        let moved_bvh = Bvh::build(&moved_boxes);
        let moved_pairs = moved_bvh.overlapping_pairs();
        let expected_pairs = exhaustive_overlapping_pairs(&moved_boxes, tolerance);
        assert_eq!(
            moved_pairs, expected_pairs,
            "motion {motion_index}: BVH pairs differ from exhaustive"
        );
        for i in 0..moved_boxes.len() {
            for j in (i + 1)..moved_boxes.len() {
                if aabb_distance(moved_boxes[i], moved_boxes[j]) <= tolerance {
                    assert!(
                        moved_pairs.binary_search(&(i, j)).is_ok(),
                        "motion {motion_index}: intersecting pair ({i}, {j}) within tolerance was missed"
                    );
                }
            }
        }
        // `transformed` rebuilds from the original boxes and must agree.
        let rebuilt = Bvh::build(&boxes).transformed(motion);
        assert_eq!(
            rebuilt.overlapping_pairs(),
            moved_pairs,
            "motion {motion_index}: transformed BVH differs from rebuild"
        );

        // Querying near a box in the transformed tree must retain within-tolerance hits.
        let query_index = 0usize;
        let query_box = expand_aabb(moved_boxes[query_index], 0.0);
        let hits = moved_bvh.query_box(expand_aabb(query_box, tolerance));
        let mut expected_hits = Vec::new();
        for (index, bounds) in moved_boxes.iter().enumerate() {
            if aabb_overlap(expand_aabb(*bounds, tolerance), expand_aabb(query_box, tolerance)) {
                expected_hits.push(index);
            }
        }
        assert_eq!(hits, expected_hits, "motion {motion_index}: query_box mismatch");
    }

    // Empty boxes are ignored and never reported.
    let with_empty = Bvh::build(&[Aabb3::empty(), first, second]);
    assert_eq!(with_empty.overlapping_pairs(), vec![(1, 2)]);
    assert_eq!(with_empty.query_box(first), vec![1, 2]);
}

#[test]
fn bvh_box_distance_matches_exhaustive_and_reports_node_visits() {
    let mut rng = Lcg::new(0x0F0F_1234_5678_9ABC);
    let mut boxes = vec![Aabb3::empty()];
    for _ in 0..140 {
        boxes.push(random_box(&mut rng, 35.0, (0.2, 6.0)));
    }
    let bvh = Bvh::build(&boxes);
    let mut point_nodes_visited = 0usize;
    let mut aabb_nodes_visited = 0usize;

    for _ in 0..40 {
        let point = Point3::new(
            rng.range(-45.0, 45.0),
            rng.range(-45.0, 45.0),
            rng.range(-45.0, 45.0),
        );
        let (result, stats) = bvh.distance_to_point_with_stats(point);
        let mut best_distance = f64::INFINITY;
        for bounds in &boxes {
            best_distance = best_distance.min(point_aabb_distance(point, *bounds));
        }
        let (index, distance) = result.expect("distance result");
        assert!(
            (distance - best_distance).abs() <= 1e-12,
            "point distance {distance} vs exhaustive {best_distance}"
        );
        assert!(
            (point_aabb_distance(point, boxes[index]) - distance).abs() <= 1e-12,
            "returned point distance index mismatch"
        );
        assert!(stats.nodes_visited > 0);
        assert!(stats.nodes_visited <= bvh.node_count());
        point_nodes_visited += stats.nodes_visited;

        let query = random_box(&mut rng, 40.0, (0.4, 6.0));
        let (result, stats) = bvh.distance_to_aabb_with_stats(query);
        let mut best_distance = f64::INFINITY;
        for bounds in &boxes {
            best_distance = best_distance.min(aabb_distance(query, *bounds));
        }
        let (index, distance) = result.expect("aabb distance result");
        assert!(
            (distance - best_distance).abs() <= 1e-12,
            "aabb distance {distance} vs exhaustive {best_distance}"
        );
        assert!(
            (aabb_distance(query, boxes[index]) - distance).abs() <= 1e-12,
            "returned aabb distance index mismatch"
        );
        assert!(stats.nodes_visited > 0);
        assert!(stats.nodes_visited <= bvh.node_count());
        aabb_nodes_visited += stats.nodes_visited;
    }

    // A localized query around one existing primitive.
    let localized = Bvh::build(&boxes);
    let target = boxes[1].center().expect("non-empty box center");
    let query = Aabb3::from_min_max(
        Point3::new(target.x - 0.5, target.y - 0.5, target.z - 0.5),
        Point3::new(target.x + 0.5, target.y + 0.5, target.z + 0.5),
    )
    .unwrap();
    let (hits, stats) = localized.query_box_with_stats(query);
    assert!(!hits.is_empty());
    assert!(stats.nodes_visited > 0);
    println!(
        "BVH distance queries: nodes_visited(point_total={point_nodes_visited}, aabb_total={aabb_nodes_visited}); localized query nodes_visited={} leaves={} primitives_tested={} hits={}",
        stats.nodes_visited,
        stats.leaves_visited,
        stats.primitives_tested,
        hits.len()
    );

    let empty = Bvh::build(&[]);
    assert!(empty.is_empty());
    assert_eq!(empty.node_count(), 0);
    assert_eq!(empty.depth(), 0);
    assert!(empty.overlapping_pairs().is_empty());
    assert!(empty.query_box(query).is_empty());
    assert!(empty.distance_to_point(Point3::ORIGIN).is_none());
    assert!(empty.distance_to_aabb(query).is_none());
    assert!(empty.transformed(&Transform3::IDENTITY).is_empty());
    assert!(!aabb_distance(Aabb3::empty(), query).is_finite());
}
