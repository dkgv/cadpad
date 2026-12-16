use super::*;
use super::super::expr::{self, Dim, ExprValue, Typed};
use super::super::registry::{self, ParamType};
use crate::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn occurrence_instances(
    occurrence: &Occurrence,
    position: [f64; 3],
    rotation: [f64; 3],
    resolved: &BTreeMap<String, Typed>,
) -> Result<Vec<(String, String, [f64; 3], [f64; 3], Option<String>)>> {
    let mut instances = vec![(
        occurrence.id.clone(),
        occurrence.name.clone(),
        position,
        rotation,
        occurrence
            .mirror
            .as_ref()
            .map(|mirror| mirror.plane.clone()),
    )];
    if let Some(pattern) = &occurrence.pattern {
        let count = match pattern {
            OccurrencePattern::Linear { count, .. } | OccurrencePattern::Circular { count, .. } => {
                count
            }
        };
        let spec = registry::ParamSpec {
            name: "count",
            ty: ParamType::Count,
            required: true,
            default: None,
            minimum: Some(1.0),
            maximum: Some(MAX_OCCURRENCES as f64),
            description: "",
        };
        let resolved_count = resolve_param(count, ParamType::Count, &spec, resolved)?;
        let count = resolved_count.as_u64().unwrap_or(1) as usize;
        match pattern {
            OccurrencePattern::Linear { step, .. } => {
                let step = resolve_vector(step, Dim::Length, 0.0, resolved)?;
                if step == [0.0; 3] {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("Occurrence `{}` linear pattern step is zero", occurrence.id),
                    ));
                }
                for index in 1..count {
                    let offset = step.map(|value| value * index as f64);
                    instances.push((
                        format!("{}[{index}]", occurrence.id),
                        format!("{}#{}", occurrence.name, index + 1),
                        [
                            position[0] + offset[0],
                            position[1] + offset[1],
                            position[2] + offset[2],
                        ],
                        rotation,
                        occurrence
                            .mirror
                            .as_ref()
                            .map(|mirror| mirror.plane.clone()),
                    ));
                }
            }
            OccurrencePattern::Circular {
                angle,
                center,
                axis,
                ..
            } => {
                let angle = resolve_scalar(
                    angle,
                    Dim::Angle,
                    &registry::ParamSpec {
                        name: "angle",
                        ty: ParamType::Angle,
                        required: true,
                        default: None,
                        minimum: None,
                        maximum: None,
                        description: "",
                    },
                    resolved,
                )?
                .as_f64()
                .unwrap_or(0.0);
                let center = resolve_vector(center, Dim::Length, 0.0, resolved)?;
                if !matches!(axis.as_str(), "x" | "y" | "z") {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!(
                            "Occurrence `{}` circular pattern axis must be x, y or z",
                            occurrence.id
                        ),
                    ));
                }
                for index in 1..count {
                    let step = angle * index as f64;
                    let mut point = [
                        position[0] - center[0],
                        position[1] - center[1],
                        position[2] - center[2],
                    ];
                    let (sin, cos) = step.sin_cos();
                    match axis.as_str() {
                        "x" => {
                            let (y, z) = (point[1], point[2]);
                            point[1] = y * cos - z * sin;
                            point[2] = y * sin + z * cos;
                        }
                        "y" => {
                            let (z, x) = (point[2], point[0]);
                            point[0] = z * sin + x * cos;
                            point[2] = z * cos - x * sin;
                        }
                        _ => {
                            let (x, y) = (point[0], point[1]);
                            point[0] = x * cos - y * sin;
                            point[1] = x * sin + y * cos;
                        }
                    }
                    let mut rotated = rotation;
                    match axis.as_str() {
                        "x" => rotated[0] += step,
                        "y" => rotated[1] += step,
                        _ => rotated[2] += step,
                    }
                    instances.push((
                        format!("{}[{index}]", occurrence.id),
                        format!("{}#{}", occurrence.name, index + 1),
                        [
                            center[0] + point[0],
                            center[1] + point[1],
                            center[2] + point[2],
                        ],
                        rotated,
                        occurrence
                            .mirror
                            .as_ref()
                            .map(|mirror| mirror.plane.clone()),
                    ));
                }
            }
        }
    }
    if let Some(mirror) = &occurrence.mirror {
        let offset = resolve_scalar(
            &mirror.offset,
            Dim::Length,
            &registry::ParamSpec {
                name: "offset",
                ty: ParamType::Length,
                required: false,
                default: None,
                minimum: None,
                maximum: None,
                description: "",
            },
            resolved,
        )?
        .as_f64()
        .unwrap_or(0.0);
        let axis = match mirror.plane.as_str() {
            "x" => 0,
            "y" => 1,
            _ => 2,
        };
        for instance in &mut instances {
            instance.2[axis] = 2.0 * offset - instance.2[axis];
        }
    }
    Ok(instances)
}

pub(super) fn resolve_param(
    value: &Value,
    ty: ParamType,
    spec: &registry::ParamSpec,
    resolved: &BTreeMap<String, Typed>,
) -> Result<Value> {
    let label = spec.name;
    match ty {
        ParamType::Length => resolve_scalar(value, Dim::Length, spec, resolved),
        ParamType::Angle => resolve_scalar(value, Dim::Angle, spec, resolved),
        ParamType::Scalar => resolve_scalar(value, Dim::Scalar, spec, resolved),
        ParamType::Count => {
            let value = resolve_scalar(value, Dim::Scalar, spec, resolved)?;
            let number = value.as_f64().unwrap_or_default();
            if number < 0.0 || number.fract() != 0.0 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` must be a non-negative whole number"),
                ));
            }
            Ok(json!(number as u64))
        }
        ParamType::Lengths | ParamType::Lengths3 | ParamType::Angles3 | ParamType::UnitVector => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` must be an array"),
                ));
            };
            let minimum = if matches!(ty, ParamType::Lengths3 | ParamType::Angles3) {
                3
            } else {
                2
            };
            if items.len() < minimum || items.len() > 3 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` must contain {minimum} to 3 values"),
                ));
            }
            let mut out = Vec::new();
            for item in items {
                out.push(resolve_scalar(
                    item,
                    if ty == ParamType::UnitVector {
                        Dim::Scalar
                    } else if ty == ParamType::Angles3 {
                        Dim::Angle
                    } else {
                        Dim::Length
                    },
                    spec,
                    resolved,
                )?);
            }
            while out.len() < 3 {
                out.push(json!(0.0));
            }
            if ty == ParamType::UnitVector {
                let values = out.iter().filter_map(Value::as_f64).collect::<Vec<_>>();
                let length = values.iter().map(|v| v * v).sum::<f64>().sqrt();
                if !length.is_finite() || length <= 0.0 {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("`{label}` must be a non-zero vector"),
                    ));
                }
            }
            Ok(Value::Array(out))
        }
        ParamType::Bool => value
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{label}` must be a boolean"))),
        ParamType::Axis => match value.as_str() {
            Some(value @ ("x" | "y" | "z" | "-x" | "-y" | "-z")) => Ok(json!(value)),
            _ => Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}` must be x, y, z, -x, -y or -z"),
            )),
        },
        ParamType::Anchor => match value.as_str() {
            Some(value @ ("corner" | "center")) => Ok(json!(value)),
            _ => Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}` must be corner or center"),
            )),
        },
        ParamType::Profile => resolve_profile(value, resolved),
        ParamType::Path => resolve_path(value, resolved, label),
        ParamType::Sections => resolve_sections(value, resolved, label),
        ParamType::Text => value
            .as_str()
            .filter(|value| !value.trim().is_empty() && value.len() <= 240)
            .map(|value| json!(value))
            .ok_or_else(|| {
                invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` must be a non-empty asset key"),
                )
            }),
        ParamType::EdgeSelector => {
            registry::validate_edge_selector(value, label == "edges").map_err(|message| {
                invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` {message}"),
                )
            })?;
            let mut resolved_selector = value.clone();
            if let Some(queries) = resolved_selector.as_array_mut() {
                for query in queries {
                    let Some(object) = query.as_object_mut() else {
                        continue;
                    };
                    for key in ["radius", "distance"] {
                        let Some(expression) = object.get(key).cloned() else {
                            continue;
                        };
                        let spec = registry::ParamSpec {
                            name: if key == "radius" { "radius" } else { "distance" },
                            ty: ParamType::Length,
                            required: true,
                            default: None,
                            minimum: None,
                            maximum: None,
                            description: "",
                        };
                        let resolved_value = resolve_scalar(&expression, Dim::Length, &spec, resolved)
                            .map_err(|error| {
                                invalid(
                                    "INVALID_PARAMETER",
                                    format!("`{label}` query `{key}`: {error}"),
                                )
                            })?;
                        let number = resolved_value.as_f64().ok_or_else(|| {
                            invalid(
                                "INVALID_PARAMETER",
                                format!("`{label}` query `{key}` must be finite"),
                            )
                        })?;
                        if !number.is_finite() || number <= 0.0 {
                            return Err(invalid(
                                "INVALID_PARAMETER",
                                format!("`{label}` query `{key}` must be positive and finite"),
                            ));
                        }
                        object.insert(key.to_string(), json!(number));
                    }
                }
            }
            Ok(resolved_selector)
        }
    }
}

/// Dimensional sketch editing uses a separate evaluation definition
/// (`$defs.sketch_constraint` in the generated schema and
/// `capabilities.sketch_constraint_evaluator`): profile loops carry resolved
/// expressions and dimensions, and a future sketch evaluator would solve only
/// those declared variables before `resolve_profile` emits a profile. Geometry
/// operations never run a general solver and never mutate profiles implicitly;
/// no constraint solver is implemented in this version.
pub(super) type ProfilePoint = [f64; 2];

/// Resolve one closed profile loop, including its optional inner loops.
/// Polygon bulges are tangent values (`tan(included_angle / 4)`), matching
/// common DXF practice; 0 is a straight segment. Inner loops are nested
/// profile objects and are validated for containment and intersection.
pub(super) fn resolve_profile(value: &Value, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    let mut outer = resolve_profile_loop(value, resolved)?;
    let holes = match value.get("holes") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| invalid("INVALID_PROFILE", "profile holes must be an array"))?
            .clone(),
    };
    if holes.len() > 32 {
        return Err(invalid(
            "INVALID_PROFILE",
            "profile supports at most 32 inner loops",
        ));
    }
    if !holes.is_empty() {
        let outer_points = sample_loop(&outer)?;
        if signed_area(&outer_points).abs() <= 1e-9 {
            return Err(invalid("INVALID_PROFILE", "profile encloses no area"));
        }
        let mut hole_values = Vec::new();
        let mut hole_points: Vec<Vec<ProfilePoint>> = Vec::new();
        for (index, hole) in holes.iter().enumerate() {
            if hole
                .get("holes")
                .and_then(Value::as_array)
                .is_some_and(|h| !h.is_empty())
            {
                return Err(invalid(
                    "INVALID_PROFILE",
                    format!("profile hole {index} cannot contain further loops"),
                ));
            }
            let resolved_hole = resolve_profile_loop(hole, resolved)?;
            let points = sample_loop(&resolved_hole)?;
            if signed_area(&points).abs() <= 1e-9 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    format!("profile hole {index} encloses no area"),
                ));
            }
            for point in &points {
                if !strictly_inside(*point, &outer_points) {
                    return Err(invalid(
                        "INVALID_PROFILE",
                        format!("profile hole {index} is not inside the outer loop"),
                    ));
                }
            }
            for (hole_index, other) in hole_points.iter().enumerate() {
                if loops_intersect(&points, other) {
                    return Err(invalid(
                        "INVALID_PROFILE",
                        format!("profile holes {hole_index} and {index} intersect"),
                    ));
                }
            }
            hole_points.push(points);
            hole_values.push(resolved_hole);
        }
        outer["holes"] = Value::Array(hole_values);
    }
    Ok(outer)
}

pub(super) fn resolve_profile_loop(value: &Value, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    let Some(profile) = value.as_object() else {
        return Err(invalid("INVALID_PROFILE", "profile must be an object"));
    };
    let spec = registry::ParamSpec {
        name: "profile",
        ty: ParamType::Length,
        required: true,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    let length = |value: &Value| -> Result<f64> {
        resolve_scalar(value, Dim::Length, &spec, resolved)?
            .as_f64()
            .ok_or_else(|| invalid("INVALID_PROFILE", "profile value must be finite"))
    };
    let point = |value: &Value| -> Result<ProfilePoint> {
        let Some(items) = value.as_array() else {
            return Err(invalid("INVALID_PROFILE", "profile point must be [x, y]"));
        };
        if items.len() != 2 {
            return Err(invalid("INVALID_PROFILE", "profile point must be [x, y]"));
        }
        Ok([length(&items[0])?, length(&items[1])?])
    };
    match profile.get("kind").and_then(Value::as_str) {
        Some("polygon") => {
            let Some(points) = profile.get("points").and_then(Value::as_array) else {
                return Err(invalid("INVALID_PROFILE", "polygon profile needs points"));
            };
            if points.len() < 3 || points.len() > 4096 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "polygon profile needs 3 to 4096 points",
                ));
            }
            let points = points.iter().map(point).collect::<Result<Vec<_>>>()?;
            let bulges = match profile.get("bulges") {
                None => vec![0.0; points.len()],
                Some(value) => {
                    let Some(items) = value.as_array() else {
                        return Err(invalid(
                            "INVALID_PROFILE",
                            "polygon bulges must be an array",
                        ));
                    };
                    if items.len() != points.len() {
                        return Err(invalid(
                            "INVALID_PROFILE",
                            "polygon bulges must match the point count",
                        ));
                    }
                    let mut bulges = Vec::with_capacity(items.len());
                    for item in items {
                        let bulge = resolve_scalar(item, Dim::Scalar, &spec, resolved)?
                            .as_f64()
                            .ok_or_else(|| {
                                invalid("INVALID_PROFILE", "polygon bulge must be finite")
                            })?;
                        if bulge.abs() > 1.0e3 {
                            return Err(invalid(
                                "INVALID_PROFILE",
                                "polygon bulge magnitude is out of range",
                            ));
                        }
                        bulges.push(bulge);
                    }
                    bulges
                }
            };
            if points
                .windows(2)
                .chain(std::iter::once(&[points[points.len() - 1], points[0]][..]))
                .enumerate()
                .any(|(index, pair)| {
                    let dx = pair[1][0] - pair[0][0];
                    let dy = pair[1][1] - pair[0][1];
                    (dx * dx + dy * dy).sqrt() <= 1e-9 && bulges[index].abs() <= 1e-12
                })
            {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "polygon profile has a zero-length segment",
                ));
            }
            let points = if signed_area(&points) < 0.0 {
                reverse_loop(points, bulges)
            } else {
                (points, bulges)
            };
            let (points, bulges) = points;
            let mut out = json!({"kind":"polygon","points":points});
            if bulges.iter().any(|bulge| bulge.abs() > 1e-12) {
                out["bulges"] = json!(bulges);
            }
            let sampled = sample_loop(&out)?;
            if loop_self_intersects(&sampled) {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "polygon profile self-intersects",
                ));
            }
            Ok(out)
        }
        Some("rectangle") => {
            let Some(size) = profile.get("size") else {
                return Err(invalid("INVALID_PROFILE", "rectangle profile needs size"));
            };
            let Some(items) = size.as_array() else {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "rectangle size must be [width, height]",
                ));
            };
            if items.len() != 2 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "rectangle size must be [width, height]",
                ));
            }
            let width = length(&items[0])?;
            let height = length(&items[1])?;
            if width <= 0.0 || height <= 0.0 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "rectangle dimensions must be positive",
                ));
            }
            let center = match profile.get("center") {
                Some(value) => point(value)?,
                None => [0.0, 0.0],
            };
            Ok(json!({"kind":"rectangle","size":[width,height],"center":center}))
        }
        Some("circle") => {
            let diameter = length(profile.get("diameter").unwrap_or(&Value::Null))?;
            if diameter <= 0.0 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "circle diameter must be positive",
                ));
            }
            let center = match profile.get("center") {
                Some(value) => point(value)?,
                None => [0.0, 0.0],
            };
            Ok(json!({"kind":"circle","diameter":diameter,"center":center}))
        }
        Some("slot") => {
            let slot_length = length(profile.get("length").unwrap_or(&Value::Null))?;
            let slot_width = length(profile.get("width").unwrap_or(&Value::Null))?;
            if slot_length <= 0.0 || slot_width <= 0.0 {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "slot length and width must be positive",
                ));
            }
            if slot_length < slot_width {
                return Err(invalid(
                    "INVALID_PROFILE",
                    "slot length must be at least the width",
                ));
            }
            let center = match profile.get("center") {
                Some(value) => point(value)?,
                None => [0.0, 0.0],
            };
            Ok(json!({"kind":"slot","length":slot_length,"width":slot_width,"center":center}))
        }
        _ => Err(invalid(
            "INVALID_PROFILE",
            "profile kind must be polygon, rectangle, circle or slot",
        )),
    }
}

pub(super) fn reverse_loop(mut points: Vec<ProfilePoint>, bulges: Vec<f64>) -> (Vec<ProfilePoint>, Vec<f64>) {
    let count = points.len();
    let reversed_bulges = (0..count)
        .map(|index| -bulges[(count + count - 2 - index) % count])
        .collect();
    points.reverse();
    (points, reversed_bulges)
}

/// Sample a closed loop boundary, following circular bulges. This is used only
/// to validate nested loops; exact geometry is constructed by OCCT.
pub(super) fn sample_loop(profile: &Value) -> Result<Vec<ProfilePoint>> {
    let kind = profile["kind"].as_str().unwrap_or_default();
    match kind {
        "circle" => {
            let center = profile["center"]
                .as_array()
                .map(|items| {
                    [
                        items[0].as_f64().unwrap_or(0.0),
                        items[1].as_f64().unwrap_or(0.0),
                    ]
                })
                .unwrap_or([0.0, 0.0]);
            let radius = profile["diameter"].as_f64().unwrap_or(0.0) / 2.0;
            Ok((0..64)
                .map(|index| {
                    let angle = std::f64::consts::TAU * index as f64 / 64.0;
                    [
                        center[0] + radius * angle.cos(),
                        center[1] + radius * angle.sin(),
                    ]
                })
                .collect())
        }
        "rectangle" => {
            let size = profile["size"].as_array().unwrap();
            let center = profile["center"]
                .as_array()
                .map(|items| {
                    [
                        items[0].as_f64().unwrap_or(0.0),
                        items[1].as_f64().unwrap_or(0.0),
                    ]
                })
                .unwrap_or([0.0, 0.0]);
            let half = [
                size[0].as_f64().unwrap_or(0.0) / 2.0,
                size[1].as_f64().unwrap_or(0.0) / 2.0,
            ];
            Ok(vec![
                [center[0] - half[0], center[1] - half[1]],
                [center[0] + half[0], center[1] - half[1]],
                [center[0] + half[0], center[1] + half[1]],
                [center[0] - half[0], center[1] + half[1]],
            ])
        }
        "slot" => {
            let slot_length = profile["length"].as_f64().unwrap_or(0.0);
            let width = profile["width"].as_f64().unwrap_or(0.0);
            let center = profile["center"]
                .as_array()
                .map(|items| {
                    [
                        items[0].as_f64().unwrap_or(0.0),
                        items[1].as_f64().unwrap_or(0.0),
                    ]
                })
                .unwrap_or([0.0, 0.0]);
            let radius = width / 2.0;
            let straight = slot_length - width;
            let mut points = vec![
                [center[0] - straight / 2.0, center[1] - radius],
                [center[0] + straight / 2.0, center[1] - radius],
            ];
            for index in 1..=16 {
                let angle =
                    -std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * index as f64 / 16.0;
                points.push([
                    center[0] + straight / 2.0 + radius * angle.cos(),
                    center[1] + radius * angle.sin(),
                ]);
            }
            points.push([center[0] + straight / 2.0, center[1] + radius]);
            points.push([center[0] - straight / 2.0, center[1] + radius]);
            for index in 1..=16 {
                let angle =
                    std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * index as f64 / 16.0;
                points.push([
                    center[0] - straight / 2.0 + radius * angle.cos(),
                    center[1] + radius * angle.sin(),
                ]);
            }
            points.push([center[0] - straight / 2.0, center[1] - radius]);
            Ok(points)
        }
        "polygon" => {
            let points: Vec<ProfilePoint> = profile["points"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    [
                        item[0].as_f64().unwrap_or(0.0),
                        item[1].as_f64().unwrap_or(0.0),
                    ]
                })
                .collect();
            let bulges: Vec<f64> = profile
                .get("bulges")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_f64().unwrap_or(0.0))
                        .collect()
                })
                .unwrap_or_else(|| vec![0.0; points.len()]);
            let mut out = Vec::new();
            for index in 0..points.len() {
                let start = points[index];
                let end = points[(index + 1) % points.len()];
                let bulge = bulges[index];
                if bulge.abs() <= 1e-12 {
                    out.push(start);
                    continue;
                }
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let chord = (dx * dx + dy * dy).sqrt();
                if chord <= 1e-9 {
                    return Err(invalid(
                        "INVALID_PROFILE",
                        "polygon profile has a zero-length arc segment",
                    ));
                }
                let mid = [
                    (start[0] + end[0]) / 2.0 - dy * bulge / 2.0,
                    (start[1] + end[1]) / 2.0 + dx * bulge / 2.0,
                ];
                let circle = circle_through(start, mid, end).ok_or_else(|| {
                    invalid(
                        "INVALID_PROFILE",
                        "polygon profile has a degenerate arc segment",
                    )
                })?;
                let (start_angle, sweep) = arc_angles(circle.0, start, mid, end);
                let steps = 16;
                for step in 0..steps {
                    let angle = start_angle + sweep * step as f64 / steps as f64;
                    out.push([
                        circle.0[0] + circle.1 * angle.cos(),
                        circle.0[1] + circle.1 * angle.sin(),
                    ]);
                }
            }
            Ok(out)
        }
        _ => Err(invalid("INVALID_PROFILE", "unsupported profile loop")),
    }
}

pub(super) fn circle_through(
    a: ProfilePoint,
    b: ProfilePoint,
    c: ProfilePoint,
) -> Option<(ProfilePoint, f64)> {
    let determinant = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if determinant.abs() <= 1e-12 {
        return None;
    }
    let a2 = a[0] * a[0] + a[1] * a[1];
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    let center = [
        (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / determinant,
        (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / determinant,
    ];
    let radius = ((a[0] - center[0]).powi(2) + (a[1] - center[1]).powi(2)).sqrt();
    Some((center, radius))
}

pub(super) fn arc_angles(
    center: ProfilePoint,
    start: ProfilePoint,
    mid: ProfilePoint,
    end: ProfilePoint,
) -> (f64, f64) {
    let angle = |point: ProfilePoint| (point[1] - center[1]).atan2(point[0] - center[0]);
    let a = angle(start);
    let m = angle(mid);
    let b = angle(end);
    let cross =
        (end[0] - start[0]) * (mid[1] - start[1]) - (end[1] - start[1]) * (mid[0] - start[0]);
    let normalized = |value: f64| value.rem_euclid(std::f64::consts::TAU);
    let mut sweep = normalized(b - a);
    if cross >= 0.0 {
        if sweep == 0.0 {
            sweep = std::f64::consts::TAU;
        }
        let mid_sweep = normalized(m - a);
        if mid_sweep > sweep {
            sweep = std::f64::consts::TAU - sweep;
        }
    } else {
        sweep = -normalized(a - b);
        if sweep == 0.0 {
            sweep = -std::f64::consts::TAU;
        }
        let mid_sweep = normalized(a - m);
        if mid_sweep > -sweep {
            sweep = std::f64::consts::TAU + sweep;
        }
    }
    (a, sweep)
}

pub(super) fn signed_area(points: &[ProfilePoint]) -> f64 {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum::<f64>()
        / 2.0
}

pub(super) fn orientation(a: ProfilePoint, b: ProfilePoint, c: ProfilePoint) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

pub(super) fn segments_cross(a: ProfilePoint, b: ProfilePoint, c: ProfilePoint, d: ProfilePoint) -> bool {
    let o1 = orientation(a, b, c);
    let o2 = orientation(a, b, d);
    let o3 = orientation(c, d, a);
    let o4 = orientation(c, d, b);
    o1 * o2 < -1e-12 && o3 * o4 < -1e-12
}

/// True when a closed loop crosses itself: two non-adjacent segments of the
/// cyclic boundary intersect. Uses the O(n log n) Shamos–Hoey sweep-line
/// algorithm, stopping at the first crossing. Sampling only validates topology;
/// exact geometry is still constructed by OCCT.
pub(super) fn loop_self_intersects(points: &[ProfilePoint]) -> bool {
    use std::cell::Cell;
    use std::cmp::Ordering;
    use std::ops::Bound::{Excluded, Unbounded};

    let count = points.len();
    if count < 4 {
        return false;
    }

    #[derive(Clone, Copy)]
    struct Segment {
        left: ProfilePoint,
        right: ProfilePoint,
        slope: f64,
    }

    impl Segment {
        fn y_at(&self, x: f64) -> f64 {
            if x == self.left[0] {
                self.left[1]
            } else if x == self.right[0] {
                self.right[1]
            } else {
                let dx = self.right[0] - self.left[0];
                self.left[1] + ((x - self.left[0]) / dx) * (self.right[1] - self.left[1])
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum EventKind {
        Right = 0,
        Vertical = 1,
        Left = 2,
    }

    struct Event {
        x: f64,
        y: f64,
        kind: EventKind,
        seg_id: usize,
    }

    struct SweepState<'a> {
        segments: &'a [Option<Segment>],
        sweep_x: Cell<f64>,
    }

    #[derive(Clone, Copy)]
    enum SweepKey {
        Segment(usize),
        /// Lower/upper probe at a fixed y for querying vertical segments.
        Probe { y: f64, upper: bool },
    }

    #[derive(Clone, Copy)]
    struct ActiveEntry<'a> {
        key: SweepKey,
        state: &'a SweepState<'a>,
    }

    impl ActiveEntry<'_> {
        fn y_and_slope(&self) -> (f64, f64, u8, usize) {
            match self.key {
                SweepKey::Segment(id) => {
                    let seg = self.state.segments[id].expect("active segment must exist");
                    (seg.y_at(self.state.sweep_x.get()), seg.slope, 1, id)
                }
                SweepKey::Probe { y, upper } => {
                    if upper {
                        (y, f64::INFINITY, 2, usize::MAX)
                    } else {
                        (y, f64::NEG_INFINITY, 0, 0)
                    }
                }
            }
        }
    }

    impl PartialEq for ActiveEntry<'_> {
        fn eq(&self, other: &Self) -> bool {
            self.cmp(other) == Ordering::Equal
        }
    }

    impl Eq for ActiveEntry<'_> {}

    impl PartialOrd for ActiveEntry<'_> {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for ActiveEntry<'_> {
        fn cmp(&self, other: &Self) -> Ordering {
            let (ay, aslope, atag, aid) = self.y_and_slope();
            let (by, bslope, btag, bid) = other.y_and_slope();
            ay.total_cmp(&by)
                .then_with(|| aslope.total_cmp(&bslope))
                .then_with(|| atag.cmp(&btag))
                .then_with(|| aid.cmp(&bid))
        }
    }

    fn cmp_point(a: ProfilePoint, b: ProfilePoint) -> Ordering {
        a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1]))
    }

    fn edges_adjacent(a: usize, b: usize, count: usize) -> bool {
        a == b || (a + 1) % count == b || (b + 1) % count == a
    }

    fn non_adjacent_cross(segments: &[Option<Segment>], a: usize, b: usize, count: usize) -> bool {
        if edges_adjacent(a, b, count) {
            return false;
        }
        let (Some(sa), Some(sb)) = (segments[a], segments[b]) else {
            return false;
        };
        segments_cross(sa.left, sa.right, sb.left, sb.right)
    }

    let mut segments: Vec<Option<Segment>> = Vec::with_capacity(count);
    let mut events = Vec::with_capacity(count * 2);

    for id in 0..count {
        let p = points[id];
        let q = points[(id + 1) % count];
        if !p[0].is_finite() || !p[1].is_finite() || !q[0].is_finite() || !q[1].is_finite() {
            segments.push(None);
            continue;
        }
        let (left, right) = if cmp_point(p, q) != Ordering::Greater {
            (p, q)
        } else {
            (q, p)
        };
        if left == right {
            segments.push(None);
            continue;
        }
        let dx = right[0] - left[0];
        let slope = if dx == 0.0 {
            f64::INFINITY
        } else {
            (right[1] - left[1]) / dx
        };
        segments.push(Some(Segment { left, right, slope }));
        if dx == 0.0 {
            events.push(Event {
                x: left[0],
                y: left[1],
                kind: EventKind::Vertical,
                seg_id: id,
            });
        } else {
            events.push(Event {
                x: left[0],
                y: left[1],
                kind: EventKind::Left,
                seg_id: id,
            });
            events.push(Event {
                x: right[0],
                y: right[1],
                kind: EventKind::Right,
                seg_id: id,
            });
        }
    }

    events.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.y.total_cmp(&b.y))
            .then_with(|| a.seg_id.cmp(&b.seg_id))
    });

    let state = SweepState {
        segments: &segments,
        sweep_x: Cell::new(events.first().map_or(0.0, |e| e.x)),
    };
    let mut active: BTreeSet<ActiveEntry<'_>> = BTreeSet::new();

    for event in events {
        match event.kind {
            EventKind::Right => {
                // Remove before advancing sweep_x to event.x so segments that
                // meet at their right endpoint retain their pre-endpoint order.
                let entry = ActiveEntry {
                    key: SweepKey::Segment(event.seg_id),
                    state: &state,
                };
                let pred_id = active
                    .range(..entry)
                    .next_back()
                    .and_then(|e| match e.key {
                        SweepKey::Segment(id) => Some(id),
                        SweepKey::Probe { .. } => None,
                    });
                let succ_id = active
                    .range((Excluded(entry), Unbounded))
                    .next()
                    .and_then(|e| match e.key {
                        SweepKey::Segment(id) => Some(id),
                        SweepKey::Probe { .. } => None,
                    });
                if !active.remove(&entry) {
                    active.retain(|e| !matches!(e.key, SweepKey::Segment(id) if id == event.seg_id));
                }
                if let (Some(pred), Some(succ)) = (pred_id, succ_id) {
                    if non_adjacent_cross(&segments, pred, succ, count) {
                        return true;
                    }
                }
            }
            EventKind::Vertical => {
                state.sweep_x.set(event.x);
                let Some(vseg) = segments[event.seg_id] else {
                    continue;
                };
                let lo = ActiveEntry {
                    key: SweepKey::Probe {
                        y: vseg.left[1],
                        upper: false,
                    },
                    state: &state,
                };
                let hi = ActiveEntry {
                    key: SweepKey::Probe {
                        y: vseg.right[1],
                        upper: true,
                    },
                    state: &state,
                };
                for other in active.range(lo..=hi) {
                    if let SweepKey::Segment(other_id) = other.key {
                        if non_adjacent_cross(&segments, event.seg_id, other_id, count) {
                            return true;
                        }
                    }
                }
            }
            EventKind::Left => {
                state.sweep_x.set(event.x);
                let entry = ActiveEntry {
                    key: SweepKey::Segment(event.seg_id),
                    state: &state,
                };
                active.insert(entry);
                if let Some(pred) = active.range(..entry).next_back() {
                    if let SweepKey::Segment(pred_id) = pred.key {
                        if non_adjacent_cross(&segments, pred_id, event.seg_id, count) {
                            return true;
                        }
                    }
                }
                if let Some(succ) = active.range((Excluded(entry), Unbounded)).next() {
                    if let SweepKey::Segment(succ_id) = succ.key {
                        if non_adjacent_cross(&segments, event.seg_id, succ_id, count) {
                            return true;
                        }
                    }
                }
            }
        }
    }

    false
}

pub(super) fn loops_intersect(left: &[ProfilePoint], right: &[ProfilePoint]) -> bool {
    for (a, b) in left
        .iter()
        .zip(left.iter().cycle().skip(1))
        .take(left.len())
    {
        for (c, d) in right
            .iter()
            .zip(right.iter().cycle().skip(1))
            .take(right.len())
        {
            if segments_cross(*a, *b, *c, *d) {
                return true;
            }
        }
    }
    false
}

pub(super) fn strictly_inside(point: ProfilePoint, boundary: &[ProfilePoint]) -> bool {
    let mut inside = false;
    for (a, b) in boundary
        .iter()
        .zip(boundary.iter().cycle().skip(1))
        .take(boundary.len())
    {
        if (a[1] > point[1]) != (b[1] > point[1]) {
            let x = a[0] + (point[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if x > point[0] {
                inside = !inside;
            }
        }
    }
    if !inside {
        return false;
    }
    boundary
        .iter()
        .zip(boundary.iter().cycle().skip(1))
        .take(boundary.len())
        .all(|(a, b)| {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let length = (dx * dx + dy * dy).sqrt();
            if length <= 1e-12 {
                return true;
            }
            let distance = ((point[0] - a[0]) * dy - (point[1] - a[1]) * dx).abs() / length;
            distance > 1e-7
        })
}

pub(super) fn resolve_path(value: &Value, resolved: &BTreeMap<String, Typed>, label: &str) -> Result<Value> {
    let Some(points) = value.as_array() else {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{label}` must be an array of [x, y, z] points"),
        ));
    };
    if points.len() < 2 || points.len() > 64 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{label}` needs 2 to 64 points"),
        ));
    }
    let spec = registry::ParamSpec {
        name: "path",
        ty: ParamType::Length,
        required: true,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    let mut out = Vec::with_capacity(points.len());
    let mut previous: Option<[f64; 3]> = None;
    for point in points {
        let Some(items) = point.as_array() else {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}` points must be [x, y, z]"),
            ));
        };
        if items.len() != 3 {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}` points must be [x, y, z]"),
            ));
        }
        let coords = [
            resolve_scalar(&items[0], Dim::Length, &spec, resolved)?
                .as_f64()
                .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{label}` must be finite")))?,
            resolve_scalar(&items[1], Dim::Length, &spec, resolved)?
                .as_f64()
                .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{label}` must be finite")))?,
            resolve_scalar(&items[2], Dim::Length, &spec, resolved)?
                .as_f64()
                .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{label}` must be finite")))?,
        ];
        if let Some(prior) = previous {
            let dx = coords[0] - prior[0];
            let dy = coords[1] - prior[1];
            let dz = coords[2] - prior[2];
            if (dx * dx + dy * dy + dz * dz).sqrt() <= 1e-9 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("`{label}` has a zero-length segment"),
                ));
            }
        }
        previous = Some(coords);
        out.push(json!([coords[0], coords[1], coords[2]]));
    }
    Ok(Value::Array(out))
}

pub(super) fn resolve_sections(
    value: &Value,
    resolved: &BTreeMap<String, Typed>,
    label: &str,
) -> Result<Value> {
    let Some(sections) = value.as_array() else {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{label}` must be an array of loft sections"),
        ));
    };
    if sections.len() < 2 || sections.len() > 32 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{label}` needs 2 to 32 sections"),
        ));
    }
    let at_spec = registry::ParamSpec {
        name: "at",
        ty: ParamType::Length,
        required: false,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    let mut out = Vec::with_capacity(sections.len());
    let mut previous: Option<[f64; 3]> = None;
    for (index, section) in sections.iter().enumerate() {
        let Some(object) = section.as_object() else {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}[{index}]` must be an object"),
            ));
        };
        let Some(profile) = object.get("profile") else {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}[{index}]` needs a profile"),
            ));
        };
        let profile = resolve_profile(profile, resolved)?;
        let at = match object.get("at") {
            Some(value) => {
                let Some(items) = value.as_array() else {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("`{label}[{index}].at` must be [x, y, z]"),
                    ));
                };
                if items.len() != 3 {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("`{label}[{index}].at` must be [x, y, z]"),
                    ));
                }
                [
                    resolve_scalar(&items[0], Dim::Length, &at_spec, resolved)?
                        .as_f64()
                        .ok_or_else(|| {
                            invalid(
                                "INVALID_PARAMETER",
                                format!("`{label}[{index}].at` must be finite"),
                            )
                        })?,
                    resolve_scalar(&items[1], Dim::Length, &at_spec, resolved)?
                        .as_f64()
                        .ok_or_else(|| {
                            invalid(
                                "INVALID_PARAMETER",
                                format!("`{label}[{index}].at` must be finite"),
                            )
                        })?,
                    resolve_scalar(&items[2], Dim::Length, &at_spec, resolved)?
                        .as_f64()
                        .ok_or_else(|| {
                            invalid(
                                "INVALID_PARAMETER",
                                format!("`{label}[{index}].at` must be finite"),
                            )
                        })?,
                ]
            }
            None => [0.0, 0.0, 0.0],
        };
        if let Some(prior) = previous {
            let dx = at[0] - prior[0];
            let dy = at[1] - prior[1];
            let dz = at[2] - prior[2];
            if (dx * dx + dy * dy + dz * dz).sqrt() <= 1e-9 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!(
                        "`{label}` sections [{index}] and [{}] share the same origin",
                        index - 1
                    ),
                ));
            }
        }
        previous = Some(at);
        out.push(json!({"profile":profile,"at":[at[0],at[1],at[2]]}));
    }
    Ok(Value::Array(out))
}

pub(super) fn resolve_scalar(
    value: &Value,
    dim: Dim,
    spec: &registry::ParamSpec,
    resolved: &BTreeMap<String, Typed>,
) -> Result<Value> {
    resolve_scalar_with(value, dim, spec, resolved, true)
}

/// Resolve a scalar value without the name-based positivity heuristic, for
/// path fields whose validator reports a domain-specific message.
pub(super) fn resolve_scalar_unchecked(
    value: &Value,
    dim: Dim,
    spec: &registry::ParamSpec,
    resolved: &BTreeMap<String, Typed>,
) -> Result<Value> {
    resolve_scalar_with(value, dim, spec, resolved, false)
}

fn resolve_scalar_with(
    value: &Value,
    dim: Dim,
    spec: &registry::ParamSpec,
    resolved: &BTreeMap<String, Typed>,
    enforce_positive_names: bool,
) -> Result<Value> {
    let source = match value {
        Value::Number(number) => ExprValue::Number(number.as_f64().ok_or_else(|| {
            invalid(
                "INVALID_PARAMETER",
                format!("`{}` must be a finite number", spec.name),
            )
        })?),
        Value::String(text) => ExprValue::Text(text.clone()),
        _ => {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{}` must be a number or expression", spec.name),
            ));
        }
    };
    if !source.is_finite() {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{}` must be finite", spec.name),
        ));
    }
    let typed = match source {
        ExprValue::Number(number) => {
            let base = if dim == Dim::Angle {
                number.to_radians()
            } else {
                number
            };
            Typed::new(base, dim)?
        }
        ExprValue::Text(text) => {
            let typed = expr::evaluate(&text, Some(dim), resolved)?;
            if typed.dim != dim {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!(
                        "`{}` expects {} but `{}` is {}",
                        spec.name,
                        dim.label(),
                        text,
                        typed.dim.label()
                    ),
                ));
            }
            typed
        }
    };
    let plan_value = typed.dim.plan_value(typed.value);
    let positive = matches!(
        spec.name,
        "size" | "diameter" | "height" | "radius" | "bottom_diameter"
    );
    let nonnegative = spec.name == "top_diameter";
    if enforce_positive_names && dim == Dim::Length && positive && plan_value <= 0.0 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{}` must be positive", spec.name),
        ));
    }
    if enforce_positive_names && dim == Dim::Length && nonnegative && plan_value < 0.0 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{}` must not be negative", spec.name),
        ));
    }
    if let Some(minimum) = spec.minimum
        && plan_value < minimum
    {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{}` is below its minimum {minimum}", spec.name),
        ));
    }
    if let Some(maximum) = spec.maximum
        && plan_value > maximum
    {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{}` is above its maximum {maximum}", spec.name),
        ));
    }
    Ok(expr::json_number(plan_value))
}

pub(super) fn resolve_vector(
    values: &[Value],
    dim: Dim,
    default: f64,
    resolved: &BTreeMap<String, Typed>,
) -> Result<[f64; 3]> {
    if values.is_empty() {
        return Ok([default; 3]);
    }
    let mut out = [default; 3];
    for (index, value) in values.iter().enumerate().take(3) {
        let spec = registry::ParamSpec {
            name: "vector",
            ty: match dim {
                Dim::Length => ParamType::Length,
                Dim::Angle => ParamType::Angle,
                Dim::Scalar => ParamType::Scalar,
            },
            required: true,
            default: None,
            minimum: None,
            maximum: None,
            description: "",
        };
        let value = resolve_param(value, spec.ty, &spec, resolved)?;
        out[index] = value.as_f64().unwrap_or(default);
    }
    Ok(out)
}

pub(super) fn param_references(feature: &Feature, spec: &registry::OperationSpec) -> BTreeSet<String> {
    fn walk(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::String(text) => out.extend(ExprValue::Text(text.clone()).references()),
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            Value::Object(items) => {
                for item in items.values() {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    fn walk_profile(profile: &Value, out: &mut BTreeSet<String>) {
        if let Some(profile) = profile.as_object() {
            for key in [
                "points", "size", "center", "diameter", "length", "width", "bulges",
            ] {
                if let Some(value) = profile.get(key) {
                    walk(value, out);
                }
            }
            if let Some(holes) = profile.get("holes").and_then(Value::as_array) {
                for hole in holes {
                    walk_profile(hole, out);
                }
            }
        }
    }
    /// Tagged paths carry keyword strings (kind, axis, handedness) next to
    /// expression fields; only numeric fields may reference parameters.
    fn walk_path(path: &Value, out: &mut BTreeSet<String>) {
        match path {
            Value::Array(items) => {
                for item in items {
                    walk_path(item, out);
                }
            }
            Value::Object(items) => {
                for (key, value) in items {
                    if matches!(key.as_str(), "kind" | "axis" | "handedness") {
                        continue;
                    }
                    walk_path(value, out);
                }
            }
            _ => walk(path, out),
        }
    }
    let mut out = BTreeSet::new();
    for (name, value) in &feature.params {
        let Some(param) = registry::param(spec, name) else {
            continue;
        };
        if matches!(
            param.ty,
            ParamType::Bool
                | ParamType::Axis
                | ParamType::Anchor
                | ParamType::EdgeSelector
                | ParamType::Text
        ) {
            continue;
        }
        if param.ty == ParamType::Profile {
            walk_profile(value, &mut out);
            continue;
        }
        if param.ty == ParamType::Path {
            walk_path(value, &mut out);
            continue;
        }
        if param.ty == ParamType::Sections {
            if let Some(sections) = value.as_array() {
                for section in sections {
                    if let Some(object) = section.as_object() {
                        if let Some(profile) = object.get("profile") {
                            walk_profile(profile, &mut out);
                        }
                        for key in ["at", "rotation", "scale", "center"] {
                            if let Some(value) = object.get(key) {
                                walk(value, &mut out);
                            }
                        }
                    }
                }
            }
            continue;
        }
        walk(value, &mut out);
    }
    out
}

pub(super) fn resolve_frame_origin(
    frame: &Frame,
    frames: &BTreeMap<String, Frame>,
    resolved: &BTreeMap<String, Typed>,
) -> Result<[f64; 3]> {
    let mut origin = resolve_vector(&frame.origin, Dim::Length, 0.0, resolved)?;
    if let Some(target) = &frame.project_onto {
        let plane = frames.get(target).ok_or_else(|| {
            invalid(
                "UNKNOWN_REFERENCE",
                format!("project_onto frame `{target}` is missing"),
            )
        })?;
        let plane_origin = resolve_vector(&plane.origin, Dim::Length, 0.0, resolved)?;
        let normal = frame_direction(plane, resolved, &format!("plane `{target}`"))?;
        let delta = [
            origin[0] - plane_origin[0],
            origin[1] - plane_origin[1],
            origin[2] - plane_origin[2],
        ];
        let distance = delta[0] * normal[0] + delta[1] * normal[1] + delta[2] * normal[2];
        origin = [
            origin[0] - normal[0] * distance,
            origin[1] - normal[1] * distance,
            origin[2] - normal[2] * distance,
        ];
    }
    if let Some(offset) = &frame.offset {
        let spec = registry::ParamSpec {
            name: "offset",
            ty: ParamType::Length,
            required: true,
            default: None,
            minimum: None,
            maximum: None,
            description: "",
        };
        let offset = resolve_scalar(offset, Dim::Length, &spec, resolved)?
            .as_f64()
            .ok_or_else(|| invalid("INVALID_DOCUMENT", "Frame offset must be finite"))?;
        let direction = frame_direction(frame, resolved, "frame")?;
        origin = [
            origin[0] + direction[0] * offset,
            origin[1] + direction[1] * offset,
            origin[2] + direction[2] * offset,
        ];
    }
    Ok(origin)
}

/// Resolve a frame's direction as a unit vector, defaulting to +Z. A direction
/// that resolves to zero is a lost construction support, not an implicit axis.
pub(super) fn frame_direction(
    frame: &Frame,
    resolved: &BTreeMap<String, Typed>,
    label: &str,
) -> Result<[f64; 3]> {
    if frame.direction.is_empty() {
        return Ok([0.0, 0.0, 1.0]);
    }
    let direction = resolve_vector(&frame.direction, Dim::Scalar, 0.0, resolved)?;
    let length =
        (direction[0] * direction[0] + direction[1] * direction[1] + direction[2] * direction[2])
            .sqrt();
    if !length.is_finite() || length <= 1e-12 {
        return Err(invalid(
            "INVALID_DOCUMENT",
            format!("{label} has a degenerate direction"),
        ));
    }
    Ok([
        direction[0] / length,
        direction[1] / length,
        direction[2] / length,
    ])
}

/// Apply mate offsets and initial joint transforms on the placement DAG
/// (cycles are rejected earlier during validate).
pub(super) fn apply_mate_and_joint_poses(
    mates: &[MateRecord],
    joints: &[JointRecord],
    occurrences: &mut [PlanOccurrence],
) {
    let index: BTreeMap<String, usize> = occurrences
        .iter()
        .enumerate()
        .map(|(i, occurrence)| (occurrence.id.clone(), i))
        .collect();
    for _ in 0..=(mates.len() + joints.len()) {
        let mut changed = false;
        for mate in mates {
            let Some(&fixed_i) = index.get(&mate.fixed) else {
                continue;
            };
            let Some(&moving_i) = index.get(&mate.moving) else {
                continue;
            };
            if fixed_i == moving_i {
                continue;
            }
            let fixed = occurrences[fixed_i].position;
            let current = occurrences[moving_i].position;
            let next = match mate.kind.as_str() {
                "coincident" | "flush" => {
                    let offset = mate.offset_mm.unwrap_or(0.0);
                    let axis = mate.axis.unwrap_or([0.0, 0.0, 1.0]);
                    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
                    let dir = if len > 1e-12 {
                        [axis[0] / len, axis[1] / len, axis[2] / len]
                    } else {
                        [0.0, 0.0, 1.0]
                    };
                    [
                        fixed[0] + dir[0] * offset,
                        fixed[1] + dir[1] * offset,
                        fixed[2] + dir[2] * offset,
                    ]
                }
                "concentric" | "centered" => {
                    let offset = mate.offset_mm.unwrap_or(0.0);
                    [fixed[0], fixed[1], current[2].max(fixed[2] + offset)]
                }
                _ => current,
            };
            if occurrences[moving_i].position != next {
                occurrences[moving_i].position = next;
                changed = true;
            }
        }
        for joint in joints {
            let Some(&child_i) = index.get(&joint.child) else {
                continue;
            };
            let Some(initial) = joint.initial else {
                continue;
            };
            if let Some(axis) = joint.axis {
                let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
                if len > 1e-12 {
                    let dir = [axis[0] / len, axis[1] / len, axis[2] / len];
                    if joint.kind == "prismatic" {
                        let base = joint
                            .parent
                            .as_ref()
                            .and_then(|p| index.get(p))
                            .map(|&pi| occurrences[pi].position)
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let next = [
                            base[0] + dir[0] * initial,
                            base[1] + dir[1] * initial,
                            base[2] + dir[2] * initial,
                        ];
                        if occurrences[child_i].position != next {
                            occurrences[child_i].position = next;
                            changed = true;
                        }
                    } else if joint.kind == "revolute" {
                        let next_rot = [dir[0] * initial, dir[1] * initial, dir[2] * initial];
                        if occurrences[child_i].rotation != next_rot {
                            occurrences[child_i].rotation = next_rot;
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

pub(super) fn key_of(value: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub(super) fn add_node(
    nodes: &mut Vec<Node>,
    reverse: &mut BTreeMap<String, Vec<String>>,
    id: String,
    kind: &str,
    key: String,
    mut dependencies: Vec<String>,
) -> Result<()> {
    dependencies.sort();
    dependencies.dedup();
    for dependency in &dependencies {
        if !nodes.iter().any(|node| &node.id == dependency)
            && !dependencies.iter().any(|d| d == dependency)
        {
            return Err(invalid(
                "UNKNOWN_REFERENCE",
                format!("Node `{id}` depends on missing node `{dependency}`"),
            )
            .with_details(json!({"node":id,"dependency":dependency})));
        }
        reverse
            .entry(dependency.clone())
            .or_default()
            .push(id.clone());
    }
    nodes.push(Node {
        id,
        kind: kind.into(),
        key,
        dependencies,
    });
    Ok(())
}

pub(super) fn ensure_finite(value: &Value) -> Result<()> {
    match value {
        Value::Number(number) => {
            if number.as_f64().is_none_or(|value| !value.is_finite()) {
                Err(invalid(
                    "INVALID_GEOMETRY",
                    "Document contains a non-finite number",
                ))
            } else {
                Ok(())
            }
        }
        Value::Array(items) => items.iter().try_for_each(ensure_finite),
        Value::Object(map) => map.values().try_for_each(ensure_finite),
        _ => Ok(()),
    }
}
