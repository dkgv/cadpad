//! B-spline interpolation and least-squares approximation (G3).
//!
//! Both entry points build a clamped [`BSplineCurve`] through or near an
//! ordered polyline of 2D or 3D points. Interpolation reproduces every data
//! point; approximation keeps refining a clamped knot vector until the maximum
//! distance from the input points is no larger than the requested tolerance.

use crate::curves::{BSplineCurve, Curve, basis_derivatives, find_span};
use crate::math::{Point2, Point3};

/// Parameter assignment used to map ordered points onto `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parameterization {
    /// Equal parameter increments between consecutive points.
    Uniform,
    /// Cumulative chord length, normalized to `[0, 1]`.
    ChordLength,
    /// Cumulative square root of chord length, normalized to `[0, 1]`.
    Centripetal,
}

/// Interpolate ordered 3D points with a clamped B-spline of the given degree.
///
/// Uses centripetal parameterization and averaged knots. Returns `None` for
/// pathological input: fewer than two points, a zero degree, too few points
/// for the degree, non-finite coordinates, or consecutive coincident points.
pub fn interpolate_bspline(points: &[Point3], degree: usize) -> Option<BSplineCurve> {
    interpolate_bspline_with(points, degree, Parameterization::Centripetal)
}

/// Interpolate ordered 3D points with an explicit parameterization.
pub fn interpolate_bspline_with(
    points: &[Point3],
    degree: usize,
    parameterization: Parameterization,
) -> Option<BSplineCurve> {
    validate_points(points, degree)?;
    let parameters = parameterize(points, parameterization)?;
    let n = points.len();
    let p = degree;

    let mut knots = vec![0.0; n + p + 1];
    for index in 0..=p {
        knots[index] = 0.0;
        knots[n + index] = 1.0;
    }
    for j in 1..=(n - p - 1) {
        let sum: f64 = parameters[j..(j + p)].iter().sum();
        knots[p + j] = sum / p as f64;
    }

    let mut matrix = vec![vec![0.0; n]; n];
    let mut rhs = vec![[0.0; 3]; n];
    for i in 0..n {
        let u = parameters[i];
        let span = find_span(n - 1, p, u, &knots);
        let basis = basis_derivatives(p, &knots, span, u, 0);
        let first = span - p;
        for (offset, &coefficient) in basis[0].iter().enumerate() {
            matrix[i][first + offset] = coefficient;
        }
        rhs[i] = [points[i].x, points[i].y, points[i].z];
    }

    let solution = solve_dense(matrix, rhs)?;
    let control_points = solution
        .into_iter()
        .map(|value| Point3::new(value[0], value[1], value[2]))
        .collect();
    BSplineCurve::new(p, knots, control_points)
}

/// Interpolate ordered 2D points (`z = 0`) with a clamped B-spline.
pub fn interpolate_bspline_2d(points: &[Point2], degree: usize) -> Option<BSplineCurve> {
    let lifted = lift_2d(points);
    interpolate_bspline(&lifted, degree)
}

/// Approximate ordered 3D points with a clamped B-spline of the given degree.
///
/// The number of control points is increased deterministically until the
/// maximum distance from the curve at the input parameter values is at most
/// `tolerance` (in millimetres). Returns `None` for pathological input or if
/// the tolerance cannot be met, including `tolerance <= 0` or non-finite.
pub fn approximate_bspline(
    points: &[Point3],
    degree: usize,
    tolerance: f64,
) -> Option<BSplineCurve> {
    approximate_bspline_with(points, degree, tolerance, Parameterization::ChordLength)
}

/// Approximate ordered 3D points with an explicit parameterization.
pub fn approximate_bspline_with(
    points: &[Point3],
    degree: usize,
    tolerance: f64,
    parameterization: Parameterization,
) -> Option<BSplineCurve> {
    validate_points(points, degree)?;
    if !(tolerance.is_finite() && tolerance > 0.0) {
        return None;
    }
    let parameters = parameterize(points, parameterization)?;
    let p = degree;
    let n = points.len();
    let max_interior = n.saturating_sub(p + 1);
    let mut interior: Vec<f64> = Vec::new();

    loop {
        let curve = fit_least_squares(points, &parameters, p, &interior)?;
        let errors: Vec<f64> = (0..n)
            .map(|i| curve.eval(parameters[i]).distance(points[i]))
            .collect();
        let max_error = errors.iter().copied().fold(0.0, f64::max);
        if max_error <= tolerance {
            return Some(curve);
        }
        if interior.len() >= max_interior {
            return None;
        }
        // Insert a knot at the worst-fitting interior data parameter that is
        // not already a knot. Choosing a data parameter keeps every knot span
        // populated by data and keeps the normal equations well conditioned.
        let mut best_index: Option<usize> = None;
        let mut best_error = -1.0;
        for i in 1..(n - 1) {
            if interior.iter().any(|knot| *knot == parameters[i]) {
                continue;
            }
            if errors[i] > best_error {
                best_error = errors[i];
                best_index = Some(i);
            }
        }
        let candidate = best_index?;
        let knot = parameters[candidate];
        let position = interior.partition_point(|existing| *existing < knot);
        interior.insert(position, knot);
    }
}

/// Approximate ordered 2D points (`z = 0`) with a clamped B-spline.
pub fn approximate_bspline_2d(
    points: &[Point2],
    degree: usize,
    tolerance: f64,
) -> Option<BSplineCurve> {
    let lifted = lift_2d(points);
    approximate_bspline(&lifted, degree, tolerance)
}

fn lift_2d(points: &[Point2]) -> Vec<Point3> {
    points
        .iter()
        .map(|point| Point3::new(point.x, point.y, 0.0))
        .collect()
}

fn validate_points(points: &[Point3], degree: usize) -> Option<()> {
    if degree == 0 || points.len() < 2 || points.len() < degree + 1 {
        return None;
    }
    if !points.iter().all(|point| point.is_finite()) {
        return None;
    }
    for pair in points.windows(2) {
        let distance = pair[0].distance(pair[1]);
        if !(distance.is_finite() && distance > 0.0) {
            return None;
        }
    }
    Some(())
}

fn parameterize(points: &[Point3], parameterization: Parameterization) -> Option<Vec<f64>> {
    let n = points.len();
    let mut parameters = vec![0.0; n];
    match parameterization {
        Parameterization::Uniform => {
            let denominator = (n - 1) as f64;
            for (index, value) in parameters.iter_mut().enumerate() {
                *value = index as f64 / denominator;
            }
        }
        Parameterization::ChordLength | Parameterization::Centripetal => {
            let mut accumulated = 0.0;
            for i in 1..n {
                let chord = points[i].distance(points[i - 1]);
                if !(chord.is_finite() && chord > 0.0) {
                    return None;
                }
                let increment = if parameterization == Parameterization::Centripetal {
                    chord.sqrt()
                } else {
                    chord
                };
                accumulated += increment;
                parameters[i] = accumulated;
            }
            if !(accumulated.is_finite() && accumulated > 0.0) {
                return None;
            }
            for value in &mut parameters {
                *value /= accumulated;
            }
        }
    }
    Some(parameters)
}

/// Build and solve the endpoint-fixed least-squares system for the given
/// strictly increasing interior knots.
fn fit_least_squares(
    points: &[Point3],
    parameters: &[f64],
    degree: usize,
    interior: &[f64],
) -> Option<BSplineCurve> {
    let p = degree;
    let n = points.len();
    let control_count = p + 1 + interior.len();
    if control_count > n {
        return None;
    }
    let mut knots = Vec::with_capacity(control_count + p + 1);
    knots.extend(std::iter::repeat_n(0.0, p + 1));
    knots.extend_from_slice(interior);
    knots.extend(std::iter::repeat_n(1.0, p + 1));

    let first_point = points[0];
    let last_point = points[n - 1];
    if control_count == 2 {
        let controls = vec![first_point, last_point];
        return BSplineCurve::new(p, knots, controls);
    }

    let unknowns = control_count - 2;
    let mut normal = vec![vec![0.0; unknowns]; unknowns];
    let mut rhs = vec![[0.0; 3]; unknowns];

    for i in 1..(n - 1) {
        let u = parameters[i];
        let span = find_span(control_count - 1, p, u, &knots);
        let basis = basis_derivatives(p, &knots, span, u, 0);
        let first = span - p;
        let mut row = vec![0.0; unknowns];
        for j in 1..(control_count - 1) {
            if j >= first && j <= span {
                row[j - 1] = basis[0][j - first];
            }
        }
        let residual = [
            points[i].x - coefficients_for(&basis[0], first, span, 0) * first_point.x
                - coefficients_for(&basis[0], first, span, control_count - 1) * last_point.x,
            points[i].y - coefficients_for(&basis[0], first, span, 0) * first_point.y
                - coefficients_for(&basis[0], first, span, control_count - 1) * last_point.y,
            points[i].z - coefficients_for(&basis[0], first, span, 0) * first_point.z
                - coefficients_for(&basis[0], first, span, control_count - 1) * last_point.z,
        ];
        if !residual.iter().all(|value| value.is_finite()) {
            return None;
        }
        for a in 0..unknowns {
            let weight = row[a];
            if weight == 0.0 {
                continue;
            }
            for b in 0..unknowns {
                normal[a][b] += weight * row[b];
            }
            for component in 0..3 {
                rhs[a][component] += weight * residual[component];
            }
        }
    }

    let solution = solve_dense(normal, rhs)?;
    let mut controls = Vec::with_capacity(control_count);
    controls.push(first_point);
    for value in solution {
        controls.push(Point3::new(value[0], value[1], value[2]));
    }
    controls.push(last_point);
    BSplineCurve::new(p, knots, controls)
}

fn coefficients_for(basis: &[f64], first: usize, span: usize, control: usize) -> f64 {
    if control >= first && control <= span {
        basis[control - first]
    } else {
        0.0
    }
}

/// Solve `A X = B` for a square `n x n` matrix `A` and three right-hand sides
/// per row using Gaussian elimination with partial pivoting.
#[allow(clippy::needless_range_loop)]
fn solve_dense(mut a: Vec<Vec<f64>>, mut b: Vec<[f64; 3]>) -> Option<Vec<[f64; 3]>> {
    let n = a.len();
    if n == 0 || b.len() != n {
        return None;
    }
    let mut scale = 0.0_f64;
    for row in &a {
        for value in row {
            if !value.is_finite() {
                return None;
            }
            scale = scale.max(value.abs());
        }
    }
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let threshold = scale * f64::EPSILON * 16.0 * n as f64;

    for column in 0..n {
        let mut pivot_row = column;
        let mut pivot_value = a[column][column].abs();
        for row in (column + 1)..n {
            let value = a[row][column].abs();
            if value > pivot_value {
                pivot_value = value;
                pivot_row = row;
            }
        }
        if pivot_value <= threshold {
            return None;
        }
        if pivot_row != column {
            a.swap(column, pivot_row);
            b.swap(column, pivot_row);
        }
        let pivot = a[column][column];
        for row in (column + 1)..n {
            let factor = a[row][column] / pivot;
            if factor == 0.0 {
                continue;
            }
            a[row][column] = 0.0;
            for col in (column + 1)..n {
                a[row][col] -= factor * a[column][col];
            }
            for component in 0..3 {
                b[row][component] -= factor * b[column][component];
            }
        }
    }

    let mut solution = vec![[0.0; 3]; n];
    for row in (0..n).rev() {
        let mut sum = b[row];
        for col in (row + 1)..n {
            let coefficient = a[row][col];
            if coefficient == 0.0 {
                continue;
            }
            for component in 0..3 {
                sum[component] -= coefficient * solution[col][component];
            }
        }
        let diagonal = a[row][row];
        if diagonal.abs() <= threshold {
            return None;
        }
        for component in 0..3 {
            solution[row][component] = sum[component] / diagonal;
        }
    }
    if solution
        .iter()
        .flatten()
        .all(|value| value.is_finite())
    {
        Some(solution)
    } else {
        None
    }
}
