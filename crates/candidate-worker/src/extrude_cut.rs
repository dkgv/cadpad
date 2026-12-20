//! Extrude cut features: axis-aligned profile prisms cut from box geometry.
use crate::WorkerError;
use crate::booleans::{BooleanBoxShape, BooleanCell};
use crate::geometry::{Bounds, TOL_MM};
use crate::primitives::{Axis, HoleSpec, HoledBoxShape, Shape};
use crate::profile::{ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use std::f64::consts::TAU;

const THROUGH_MARGIN: f64 = 1.0;

pub fn apply_extrude_cut(
    existing: &Shape,
    profile: &Profile,
    at: [f64; 3],
    axis: Axis,
    through: bool,
    until: Option<&str>,
    height: Option<f64>,
    symmetric: bool,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let mode_count = usize::from(through)
        + usize::from(until.is_some())
        + usize::from(symmetric);
    if mode_count > 1 {
        return Err(WorkerError::invalid_parameter(
            "through",
            format!(
                "Feature `{feature_id}` can use only one of through, until, or symmetric"
            ),
        )
        .feature(feature_id));
    }

    let bounds = std::cell::LazyCell::new(|| existing.bounds());
    let axis_index = axis.index();
    let direction = axis.direction()[axis_index];
    let mut start = at;
    let cut_height;
    let mut cut_symmetric = false;

    if through {
        let margin = THROUGH_MARGIN;
        if direction > 0.0 {
            start[axis_index] = bounds.min[axis_index] - margin;
        } else {
            start[axis_index] = bounds.max[axis_index] + margin;
        }
        cut_height = (bounds.max[axis_index] - bounds.min[axis_index]) + 2.0 * margin;
    } else if let Some(until) = until {
        if until != "top" && until != "bottom" {
            return Err(WorkerError::invalid_parameter(
                "until",
                format!("Feature `{feature_id}` until must be top or bottom"),
            )
            .feature(feature_id));
        }
        let stop = if until == "top" {
            bounds.max[axis_index]
        } else {
            bounds.min[axis_index]
        };
        cut_height = (stop - at[axis_index]) / direction;
        if cut_height <= TOL_MM {
            return Err(WorkerError::invalid_parameter(
                "until",
                format!("Feature `{feature_id}` until plane is not ahead of the profile"),
            )
            .feature(feature_id));
        }
    } else {
        let value = height.ok_or_else(|| {
            WorkerError::invalid_parameter(
                "height",
                format!(
                    "Feature `{feature_id}` needs a positive height unless through or until is set"
                ),
            )
            .feature(feature_id)
        })?;
        if !value.is_finite() || value <= 0.0 {
            return Err(WorkerError::invalid_parameter(
                "height",
                format!("Feature `{feature_id}` parameter `height` must be positive"),
            )
            .feature(feature_id));
        }
        cut_height = value;
        cut_symmetric = symmetric;
    }
    if !cut_height.is_finite() || cut_height <= 0.0 {
        return Err(WorkerError::invalid_parameter(
            "height",
            format!("Feature `{feature_id}` extrusion height must be positive"),
        )
        .feature(feature_id));
    }

    let cut_shape = ExtrudeShape::new(
        profile.clone(),
        start,
        axis,
        cut_height,
        cut_symmetric,
        feature_id,
    );

    // Keep an exact B-rep across successive operations when the kernel can
    // stitch this cut. Otherwise retain the existing deferred compound cut.
    if matches!(existing, Shape::Brep(_))
        && let Ok(result) = crate::brep::brep_boolean(
            existing,
            &Shape::Extrude(cut_shape.clone()),
            cadpad_kernel::boolean::BooleanOp::Cut,
            feature_id,
        )
    {
        return Ok(result);
    }
    if !matches!(existing, Shape::Box(_) | Shape::BooleanBox(_)) {
        return Ok(crate::compound::CompoundShape::add_cut(
            existing,
            Shape::Extrude(cut_shape),
        ));
    }

    if let Some((center, radius)) = full_circle(profile) {
        return apply_circle_cut(
            existing,
            &bounds,
            &cut_shape,
            center,
            radius,
            axis,
            feature_id,
        );
    }

    let Some(profile_cells) = rectilinear_cells(profile) else {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` extrude cut profile must be an axis-aligned rectangle, rectilinear polygon or circle"
            ),
        )
        .feature(feature_id));
    };
    if profile_cells.is_empty() {
        return Err(WorkerError::new(
            "BOOLEAN_EMPTY",
            format!("Feature `{feature_id}` extrude cut profile encloses no material"),
        )
        .feature(feature_id));
    }

    let boolean = match existing {
        Shape::Box(base) => BooleanBoxShape::from_box(base),
        Shape::BooleanBox(shape) => shape.clone(),
        _ => {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` extrude cut operates on a {}; only box geometry is supported by the candidate kernel",
                    existing.kind()
                ),
            )
            .feature(feature_id));
        }
    };

    let (s_start, s_end) = cut_shape.s_range();
    let mut tool_cells = Vec::with_capacity(profile_cells.len());
    for ([u0, v0], [u1, v1]) in profile_cells {
        let points = [
            cut_shape.map_point([u0, v0], s_start),
            cut_shape.map_point([u1, v0], s_start),
            cut_shape.map_point([u1, v1], s_start),
            cut_shape.map_point([u0, v1], s_start),
            cut_shape.map_point([u0, v0], s_end),
            cut_shape.map_point([u1, v0], s_end),
            cut_shape.map_point([u1, v1], s_end),
            cut_shape.map_point([u0, v1], s_end),
        ];
        let cell_bounds = Bounds::from_points(points);
        if cell_bounds.size.iter().any(|size| *size <= TOL_MM) {
            continue;
        }
        tool_cells.push(BooleanCell {
            min: cell_bounds.min,
            max: cell_bounds.max,
        });
    }
    if tool_cells.is_empty() {
        return Err(WorkerError::new(
            "BOOLEAN_EMPTY",
            format!("Feature `{feature_id}` extrude cut produced an empty tool"),
        )
        .feature(feature_id));
    }
    let result = boolean.cut_cells(&tool_cells, feature_id)?;
    Ok(Shape::BooleanBox(result))
}

fn apply_circle_cut(
    existing: &Shape,
    bounds: &Bounds,
    cut_shape: &ExtrudeShape,
    center: [f64; 2],
    radius: f64,
    axis: Axis,
    feature_id: &str,
) -> Result<Shape, WorkerError> {
    let Shape::Box(base) = existing else {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular extrude cut is only supported on a box primitive by the candidate kernel"
            ),
        )
        .feature(feature_id));
    };
    let axis_index = axis.index();
    let direction = axis.direction()[axis_index];
    let (s_start, s_end) = cut_shape.s_range();
    let start_axial = cut_shape.at[axis_index];
    let a0 = start_axial + direction * s_start;
    let a1 = start_axial + direction * s_end;
    let (low, high) = (a0.min(a1), a0.max(a1));
    if low > bounds.min[axis_index] + TOL_MM || high < bounds.max[axis_index] - TOL_MM {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular extrude cut must span the full box thickness"
            ),
        )
        .feature(feature_id));
    }
    let positive_axis = match axis {
        Axis::X | Axis::NegX => Axis::X,
        Axis::Y | Axis::NegY => Axis::Y,
        Axis::Z | Axis::NegZ => Axis::Z,
    };
    let world_center = cut_shape.map_point(center, 0.0);
    let hole = HoleSpec {
        feature_id: feature_id.to_owned(),
        at: world_center,
        radius,
        axis: positive_axis,
        through: true,
        depth: None,
    };
    let (ui, vi) = hole.uv_indices();
    for index in [ui, vi] {
        if hole.at[index] - radius < base.min[index] - 1.0e-9
            || hole.at[index] + radius > base.max[index] + 1.0e-9
        {
            return Err(WorkerError::invalid_parameter(
                "profile",
                format!(
                    "Feature `{feature_id}` circular cut must lie inside the box cross-section"
                ),
            )
            .feature(feature_id));
        }
    }
    Ok(Shape::BoxWithHoles(HoledBoxShape {
        base: base.clone(),
        hole,
    }))
}

fn full_circle(profile: &Profile) -> Option<([f64; 2], f64)> {
    if !profile.holes.is_empty() || profile.outer.segments.len() != 1 {
        return None;
    }
    match &profile.outer.segments[0] {
        ProfileSegment::Arc {
            center,
            radius,
            sweep,
            ..
        } if (sweep.abs() - TAU).abs() <= 1.0e-9 => Some((*center, *radius)),
        _ => None,
    }
}

fn unique_coords(values: &mut Vec<f64>) -> Vec<f64> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f64> = Vec::new();
    for value in values.iter().copied() {
        if !value.is_finite() {
            continue;
        }
        if out
            .last()
            .is_none_or(|last| (value - last).abs() > 1.0e-9)
        {
            out.push(value);
        }
    }
    out
}

fn rectilinear_cells(profile: &Profile) -> Option<Vec<([f64; 2], [f64; 2])>> {
    let eps = 1.0e-9;
    let mut u_values = Vec::new();
    let mut v_values = Vec::new();
    for (loop_value, _) in profile.loops() {
        for segment in &loop_value.segments {
            let ProfileSegment::Line { start, end } = segment else {
                return None;
            };
            let du = (end[0] - start[0]).abs();
            let dv = (end[1] - start[1]).abs();
            if du > eps && dv > eps {
                return None;
            }
            u_values.push(start[0]);
            u_values.push(end[0]);
            v_values.push(start[1]);
            v_values.push(end[1]);
        }
    }
    let u_values = unique_coords(&mut u_values);
    let v_values = unique_coords(&mut v_values);
    if u_values.len() < 2 || v_values.len() < 2 {
        return None;
    }
    let mut cells = Vec::new();
    for ui in 0..u_values.len() - 1 {
        for vi in 0..v_values.len() - 1 {
            let center = [
                0.5 * (u_values[ui] + u_values[ui + 1]),
                0.5 * (v_values[vi] + v_values[vi + 1]),
            ];
            let in_outer = point_in_loop(&profile.outer, center);
            let in_hole = profile
                .holes
                .iter()
                .any(|hole| point_in_loop(hole, center));
            if in_outer && !in_hole {
                cells.push((
                    [u_values[ui], v_values[vi]],
                    [u_values[ui + 1], v_values[vi + 1]],
                ));
            }
        }
    }
    Some(cells)
}

fn point_in_loop(loop_value: &ProfileLoop, point: [f64; 2]) -> bool {
    let mut inside = false;
    for segment in &loop_value.segments {
        let ProfileSegment::Line { start, end } = segment else {
            return false;
        };
        let crosses = (start[1] > point[1]) != (end[1] > point[1]);
        if crosses {
            let x = start[0] + (point[1] - start[1]) * (end[0] - start[0]) / (end[1] - start[1]);
            if x > point[0] {
                inside = !inside;
            }
        }
    }
    inside
}
