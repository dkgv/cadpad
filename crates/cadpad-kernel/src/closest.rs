//! Closest-point queries on curves and surfaces (G4).
//!
//! Curves are solved by coarse sampling followed by derivative root finding
//! and Newton polishing. Surfaces use a coarse sample grid to seed a damped
//! two-parameter Newton minimization using first and second derivatives.
//! Multiple local minima are explored and the global minimum is returned.

use crate::curves::Curve;
use crate::math::Point3;
use crate::surfaces::Surface;

/// Closest point on a curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestCurvePoint {
    /// Euclidean distance from the query point to the curve.
    pub distance: f64,
    /// Curve parameter of the closest point.
    pub parameter: f64,
    /// Closest point on the curve, equal to `curve.eval(parameter)`.
    pub point: Point3,
}

/// Closest point on a surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestSurfacePoint {
    /// Euclidean distance from the query point to the surface.
    pub distance: f64,
    /// Surface parameter along the first parameter direction.
    pub u: f64,
    /// Surface parameter along the second parameter direction.
    pub v: f64,
    /// Closest point on the surface, equal to `surface.eval(u, v)`.
    pub point: Point3,
}

const CURVE_SAMPLES: usize = 256;
const SURFACE_SAMPLES: usize = 32;
const MAX_NEWTON_ITERATIONS: usize = 96;
const MAX_LINE_SEARCH_STEPS: usize = 64;
const MAX_LOCAL_MINIMA: usize = 48;

fn parameter_tolerance() -> f64 {
    f64::EPSILON * 64.0
}

/// Closest point on a curve to `query`.
///
/// Handles bounded curve domains with dense sampling and safeguarded Newton
/// refinement, and unbounded curves (such as lines) by linear projection plus
/// Newton polishing. Returns `None` for non-finite queries or invalid domains.
pub fn closest_point_on_curve<C: Curve>(
    curve: &C,
    query: Point3,
) -> Option<ClosestCurvePoint> {
    if !query.is_finite() {
        return None;
    }
    let (start, end) = curve.domain();
    if start > end || start.is_nan() || end.is_nan() {
        return None;
    }
    let result = if start.is_finite() && end.is_finite() {
        if start == end {
            let (f, _, _) = curve_terms(curve, query, start)?;
            (f, start)
        } else {
            closest_on_bounded_curve(curve, query, start, end)?
        }
    } else {
        closest_on_unbounded_curve(curve, query)?
    };
    let point = curve.eval(result.1);
    if !point.is_finite() {
        return None;
    }
    Some(ClosestCurvePoint {
        distance: point.distance(query),
        parameter: result.1,
        point,
    })
}

fn curve_terms<C: Curve>(curve: &C, query: Point3, t: f64) -> Option<(f64, f64, f64)> {
    let point = curve.eval(t);
    let d1 = curve.first_derivative(t);
    let d2 = curve.second_derivative(t);
    if !point.is_finite() || !d1.is_finite() || !d2.is_finite() {
        return None;
    }
    let r = point - query;
    let f = r.length_squared();
    let g = r.dot(d1);
    let h = d1.length_squared() + r.dot(d2);
    if f.is_finite() && g.is_finite() && h.is_finite() {
        Some((f, g, h))
    } else {
        None
    }
}

fn closest_on_bounded_curve<C: Curve>(
    curve: &C,
    query: Point3,
    start: f64,
    end: f64,
) -> Option<(f64, f64)> {
    let span = end - start;
    let count = CURVE_SAMPLES;
    let mut parameters = Vec::with_capacity(count + 1);
    let mut values = Vec::with_capacity(count + 1);
    let mut derivatives = Vec::with_capacity(count + 1);
    for index in 0..=count {
        let t = start + span * (index as f64 / count as f64);
        let (f, g, _) = curve_terms(curve, query, t)?;
        parameters.push(t);
        values.push(f);
        derivatives.push(g);
    }

    let mut best_f = f64::INFINITY;
    let mut best_t = start;
    let mut consider = |f: f64, t: f64| {
        if f.is_finite() && f < best_f {
            best_f = f;
            best_t = t;
        }
    };

    // Coarse sample minimum is always a valid fallback.
    for index in 0..=count {
        consider(values[index], parameters[index]);
    }

    // Every negative-to-positive derivative bracket contains a local minimum.
    for index in 0..count {
        let refined = if derivatives[index] <= 0.0 && derivatives[index + 1] >= 0.0 {
            refine_curve_bracket(
                curve,
                query,
                parameters[index],
                parameters[index + 1],
            )
        } else {
            None
        };
        if let Some((f, t)) = refined {
            consider(f, t);
        }
    }

    // Polish each coarse local minimum as a guard for near-tangential minima.
    for index in 0..=count {
        let left = if index > 0 {
            values[index - 1]
        } else {
            values[index]
        };
        let right = if index < count {
            values[index + 1]
        } else {
            values[index]
        };
        if values[index] <= left && values[index] <= right {
            let polished = polish_curve_newton(
                curve,
                query,
                parameters[index],
                Some((start, end)),
            );
            if let Some((f, t)) = polished {
                consider(f, t);
            }
        }
    }

    if best_f.is_finite() {
        Some((best_f, best_t))
    } else {
        None
    }
}

fn refine_curve_bracket<C: Curve>(
    curve: &C,
    query: Point3,
    mut low: f64,
    mut high: f64,
) -> Option<(f64, f64)> {
    let mut t = 0.5 * (low + high);
    let mut best_f = f64::INFINITY;
    let mut best_t = t;
    for _ in 0..MAX_NEWTON_ITERATIONS {
        let (f, g, h) = curve_terms(curve, query, t)?;
        if f < best_f {
            best_f = f;
            best_t = t;
        }
        if g == 0.0 {
            break;
        }
        if g < 0.0 {
            low = t;
        } else {
            high = t;
        }
        let midpoint = 0.5 * (low + high);
        let newton = if h > 0.0 { t - g / h } else { f64::NAN };
        let next = if newton.is_finite() && newton > low && newton < high {
            newton
        } else {
            midpoint
        };
        if (next - t).abs()
            <= parameter_tolerance() * (1.0 + t.abs().max(high.abs()))
        {
            t = next;
            break;
        }
        t = next;
    }
    let (f, _, _) = curve_terms(curve, query, t)?;
    if f < best_f {
        best_f = f;
        best_t = t;
    }
    if best_f.is_finite() {
        Some((best_f, best_t))
    } else {
        None
    }
}

fn polish_curve_newton<C: Curve>(
    curve: &C,
    query: Point3,
    start: f64,
    bounds: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    let mut t = start;
    let mut last_t = start;
    let mut best_f = f64::INFINITY;
    let mut best_t = start;
    for _ in 0..MAX_NEWTON_ITERATIONS {
        let (f, g, h) = curve_terms(curve, query, t)?;
        if f < best_f {
            best_f = f;
            best_t = t;
        }
        if g == 0.0 {
            break;
        }
        let step = if h > 0.0 { -g / h } else { -g };
        if !step.is_finite() {
            break;
        }
        let mut accepted = false;
        let mut alpha = 1.0;
        for _ in 0..MAX_LINE_SEARCH_STEPS {
            let mut candidate = t + alpha * step;
            if let Some((low, high)) = bounds {
                candidate = candidate.clamp(low, high);
            }
            if !candidate.is_finite() {
                break;
            }
            let (new_f, _, _) = curve_terms(curve, query, candidate)?;
            if new_f < f {
                t = candidate;
                accepted = true;
                break;
            }
            if candidate == t {
                break;
            }
            alpha *= 0.5;
        }
        if !accepted {
            break;
        }
        if (t - last_t).abs() <= parameter_tolerance() * (1.0 + t.abs().max(last_t.abs()))
        {
            break;
        }
        last_t = t;
    }
    let (final_f, _, _) = curve_terms(curve, query, t)?;
    if final_f < best_f {
        best_f = final_f;
        best_t = t;
    }
    if best_f.is_finite() {
        Some((best_f, best_t))
    } else {
        None
    }
}

fn closest_on_unbounded_curve<C: Curve>(
    curve: &C,
    query: Point3,
) -> Option<(f64, f64)> {
    let point = curve.eval(0.0);
    let tangent = curve.first_derivative(0.0);
    if !point.is_finite() || !tangent.is_finite() {
        return None;
    }
    let speed_squared = tangent.length_squared();
    let mut starts = vec![0.0];
    if speed_squared > 0.0 {
        starts.push((query - point).dot(tangent) / speed_squared);
    }
    let mut best: Option<(f64, f64)> = None;
    for start in starts {
        match polish_curve_newton(curve, query, start, None) {
            Some((f, t)) if best.is_none_or(|(best_f, _)| f < best_f) => {
                best = Some((f, t));
            }
            _ => {}
        }
    }
    best
}

#[derive(Clone, Copy, Debug)]
struct SurfaceSample {
    f: f64,
    gu: f64,
    gv: f64,
    huu: f64,
    huv: f64,
    hvv: f64,
}

fn surface_sample<S: Surface>(
    surface: &S,
    query: Point3,
    u: f64,
    v: f64,
) -> Option<SurfaceSample> {
    let point = surface.eval(u, v);
    let (du, dv) = surface.first_derivatives(u, v);
    let (duu, duv, dvv) = surface.second_derivatives(u, v);
    if !point.is_finite()
        || !du.is_finite()
        || !dv.is_finite()
        || !duu.is_finite()
        || !duv.is_finite()
        || !dvv.is_finite()
    {
        return None;
    }
    let r = point - query;
    let f = r.length_squared();
    let gu = r.dot(du);
    let gv = r.dot(dv);
    let huu = du.length_squared() + r.dot(duu);
    let huv = du.dot(dv) + r.dot(duv);
    let hvv = dv.length_squared() + r.dot(dvv);
    if f.is_finite()
        && gu.is_finite()
        && gv.is_finite()
        && huu.is_finite()
        && huv.is_finite()
        && hvv.is_finite()
    {
        Some(SurfaceSample {
            f,
            gu,
            gv,
            huu,
            huv,
            hvv,
        })
    } else {
        None
    }
}

/// Closest point on a surface to `query`.
///
/// Bounded parameter domains are sampled on a deterministic grid and local
/// minima are refined by damped Newton steps. Unbounded dimensions (planes,
/// cylinder axes, cone axes) are initialized by a linearized projection and
/// then refined by unconstrained Newton steps. Multi-minima queries are
/// resolved by keeping the globally smallest distance.
pub fn closest_point_on_surface<S: Surface>(
    surface: &S,
    query: Point3,
) -> Option<ClosestSurfacePoint> {
    if !query.is_finite() {
        return None;
    }
    let ((u_min, u_max), (v_min, v_max)) = surface.domain();
    if u_min > u_max
        || v_min > v_max
        || u_min.is_nan()
        || u_max.is_nan()
        || v_min.is_nan()
        || v_max.is_nan()
    {
        return None;
    }
    if u_min == u_max && v_min == v_max {
        let point = surface.eval(u_min, v_min);
        if !point.is_finite() {
            return None;
        }
        return Some(ClosestSurfacePoint {
            distance: point.distance(query),
            u: u_min,
            v: v_min,
            point,
        });
    }

    let u_bounded = u_min.is_finite() && u_max.is_finite();
    let v_bounded = v_min.is_finite() && v_max.is_finite();
    let u_samples = sample_axis(u_min, u_max, u_bounded);
    let v_samples = sample_axis(v_min, v_max, v_bounded);

    let mut seeds: Vec<(f64, f64, f64)> = Vec::new();
    let mut grid_values: Vec<f64> = Vec::new();
    for &seed_u in &u_samples {
        for &seed_v in &v_samples {
            let mut u = seed_u;
            let mut v = seed_v;
            let step = if !u_bounded || !v_bounded {
                linearized_surface_step(surface, query, seed_u, seed_v)
            } else {
                None
            };
            if let Some((step_u, step_v)) = step {
                if !u_bounded {
                    u += step_u;
                }
                if !v_bounded {
                    v += step_v;
                }
                u = u.clamp(u_min, u_max);
                v = v.clamp(v_min, v_max);
            }
            if let Some(sample) = surface_sample(surface, query, u, v) {
                seeds.push((sample.f, u, v));
                grid_values.push(sample.f);
            } else {
                grid_values.push(f64::INFINITY);
            }
        }
    }
    if seeds.is_empty() {
        return None;
    }

    let selected: Vec<(f64, f64, f64)> = if u_bounded && v_bounded {
        let nu = u_samples.len();
        let nv = v_samples.len();
        let values = grid_values;
        let mut local: Vec<(f64, f64, f64)> = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                let f = values[i * nv + j];
                if !f.is_finite() {
                    continue;
                }
                let mut is_minimum = true;
                for di in -1_i32..=1 {
                    for dj in -1_i32..=1 {
                        if di == 0 && dj == 0 {
                            continue;
                        }
                        let ni = i as i32 + di;
                        let nj = j as i32 + dj;
                        if ni < 0 || nj < 0 || ni >= nu as i32 || nj >= nv as i32 {
                            continue;
                        }
                        let neighbor = values[ni as usize * nv + nj as usize];
                        if neighbor < f {
                            is_minimum = false;
                            break;
                        }
                    }
                    if !is_minimum {
                        break;
                    }
                }
                if is_minimum {
                    local.push((f, u_samples[i], v_samples[j]));
                }
            }
        }
        local.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.total_cmp(&b.2))
        });
        local.truncate(MAX_LOCAL_MINIMA);
        let best_seed = seeds
            .iter()
            .copied()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .expect("non-empty seeds");
        if !local.iter().any(|(f, u, v)| {
            *f == best_seed.0 && *u == best_seed.1 && *v == best_seed.2
        }) {
            local.push(best_seed);
        }
        local
    } else {
        seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
        seeds.truncate(MAX_LOCAL_MINIMA.max(64));
        seeds
    };

    let mut best_f = f64::INFINITY;
    let mut best_u = selected[0].1;
    let mut best_v = selected[0].2;
    for (_, seed_u, seed_v) in selected {
        let Some((f, u, v)) = polish_surface_newton(
            surface,
            query,
            seed_u,
            seed_v,
            (u_min, u_max),
            (v_min, v_max),
        ) else {
            continue;
        };
        if f < best_f {
            best_f = f;
            best_u = u;
            best_v = v;
        }
    }
    if !best_f.is_finite() {
        return None;
    }
    let point = surface.eval(best_u, best_v);
    if !point.is_finite() {
        return None;
    }
    Some(ClosestSurfacePoint {
        distance: point.distance(query),
        u: best_u,
        v: best_v,
        point,
    })
}

fn sample_axis(min: f64, max: f64, bounded: bool) -> Vec<f64> {
    if bounded {
        let count = SURFACE_SAMPLES;
        let mut values = Vec::with_capacity(count + 1);
        for index in 0..=count {
            values.push(min + (max - min) * (index as f64 / count as f64));
        }
        values
    } else if min.is_finite() {
        vec![min]
    } else if max.is_finite() {
        vec![max]
    } else {
        vec![0.0]
    }
}

fn linearized_surface_step<S: Surface>(
    surface: &S,
    query: Point3,
    u: f64,
    v: f64,
) -> Option<(f64, f64)> {
    let point = surface.eval(u, v);
    let (du, dv) = surface.first_derivatives(u, v);
    if !point.is_finite() || !du.is_finite() || !dv.is_finite() {
        return None;
    }
    let r = query - point;
    let gu = du.dot(r);
    let gv = dv.dot(r);
    let a = du.length_squared();
    let b = du.dot(dv);
    let c = dv.length_squared();
    let det = a * c - b * b;
    let scale = (a * c).abs() + (b * b).abs();
    let threshold = f64::EPSILON * 16.0 * scale;
    if scale > 0.0 && det.abs() > threshold {
        let step_u = (gu * c - b * gv) / det;
        let step_v = (a * gv - b * gu) / det;
        if step_u.is_finite() && step_v.is_finite() {
            return Some((step_u, step_v));
        }
    }
    let step_u = if a > 0.0 { gu / a } else { 0.0 };
    let step_v = if c > 0.0 { gv / c } else { 0.0 };
    if step_u.is_finite() && step_v.is_finite() {
        Some((step_u, step_v))
    } else {
        None
    }
}

fn polish_surface_newton<S: Surface>(
    surface: &S,
    query: Point3,
    start_u: f64,
    start_v: f64,
    u_bounds: (f64, f64),
    v_bounds: (f64, f64),
) -> Option<(f64, f64, f64)> {
    let mut u = start_u;
    let mut v = start_v;
    let mut best_f = f64::INFINITY;
    let mut best_u = u;
    let mut best_v = v;
    let param_tol = parameter_tolerance();

    for _ in 0..MAX_NEWTON_ITERATIONS {
        let sample = surface_sample(surface, query, u, v)?;
        if sample.f < best_f {
            best_f = sample.f;
            best_u = u;
            best_v = v;
        }
        // A coordinate pinned at a finite bound whose gradient pushes further
        // outward is active: hold it fixed while the free coordinates move.
        let u_active = (u <= u_bounds.0 && sample.gu >= 0.0)
            || (u >= u_bounds.1 && sample.gu <= 0.0);
        let v_active = (v <= v_bounds.0 && sample.gv >= 0.0)
            || (v >= v_bounds.1 && sample.gv <= 0.0);
        let free_gu = if u_active { 0.0 } else { sample.gu };
        let free_gv = if v_active { 0.0 } else { sample.gv };
        if free_gu == 0.0 && free_gv == 0.0 {
            break;
        }
        let mut lambda = 0.0;
        let mut moved = false;
        let mut movement = 0.0;
        let initial_damping =
            (sample.huu.abs() + sample.hvv.abs() + 1.0) * f64::EPSILON.sqrt();
        for _ in 0..32 {
            let (step_u, step_v, converged) = if u_active {
                let curvature = sample.hvv + lambda;
                if !(curvature > 0.0 && curvature.is_finite()) {
                    lambda = if lambda == 0.0 {
                        initial_damping
                    } else {
                        lambda * 16.0
                    };
                    continue;
                }
                let step_v = -free_gv / curvature;
                let converged =
                    step_v.abs() <= param_tol * (1.0 + v.abs());
                (0.0, step_v, converged)
            } else if v_active {
                let curvature = sample.huu + lambda;
                if !(curvature > 0.0 && curvature.is_finite()) {
                    lambda = if lambda == 0.0 {
                        initial_damping
                    } else {
                        lambda * 16.0
                    };
                    continue;
                }
                let step_u = -free_gu / curvature;
                let converged =
                    step_u.abs() <= param_tol * (1.0 + u.abs());
                (step_u, 0.0, converged)
            } else {
                let a = sample.huu + lambda;
                let b = sample.huv;
                let c = sample.hvv + lambda;
                let det = a * c - b * b;
                if !(a > 0.0 && c > 0.0 && det > 0.0) || !det.is_finite() {
                    lambda = if lambda == 0.0 {
                        initial_damping
                    } else {
                        lambda * 16.0
                    };
                    continue;
                }
                let step_u = (-sample.gu * c + b * sample.gv) / det;
                let step_v = (-a * sample.gv + b * sample.gu) / det;
                let converged = step_u.abs().max(step_v.abs())
                    <= param_tol * (1.0 + u.abs().max(v.abs()));
                (step_u, step_v, converged)
            };
            if !step_u.is_finite() || !step_v.is_finite() {
                lambda = if lambda == 0.0 {
                    initial_damping
                } else {
                    lambda * 16.0
                };
                continue;
            }
            if converged {
                moved = true;
                movement = 0.0;
                break;
            }
            let mut alpha = 1.0;
            let mut accepted = false;
            for _ in 0..MAX_LINE_SEARCH_STEPS {
                let candidate_u = (u + alpha * step_u).clamp(u_bounds.0, u_bounds.1);
                let candidate_v = (v + alpha * step_v).clamp(v_bounds.0, v_bounds.1);
                let next = if candidate_u.is_finite() && candidate_v.is_finite() {
                    surface_sample(surface, query, candidate_u, candidate_v)
                } else {
                    None
                };
                if next.is_some_and(|next| next.f < sample.f) {
                    movement = (candidate_u - u).abs().max((candidate_v - v).abs());
                    u = candidate_u;
                    v = candidate_v;
                    accepted = true;
                    break;
                }
                alpha *= 0.5;
            }
            if accepted {
                moved = true;
                break;
            }
            lambda = if lambda == 0.0 {
                initial_damping
            } else {
                lambda * 16.0
            };
        }
        if !moved {
            break;
        }
        if movement <= param_tol * (1.0 + u.abs().max(v.abs())) {
            if surface_sample(surface, query, u, v)
                .is_some_and(|sample| sample.f < best_f)
            {
                best_u = u;
                best_v = v;
            }
            break;
        }
    }

    let final_sample = surface_sample(surface, query, best_u, best_v)?;
    Some((final_sample.f, best_u, best_v))
}
