use super::*;
use super::helpers::*;
use super::super::expr::{Dim, Typed};
use super::super::registry;
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReferenceDiagnostic {
    pub scope: String,
    pub owner: String,
    pub id: String,
    pub target: String,
    pub status: String,
    pub candidates: Vec<String>,
    pub message: String,
}

impl Plan {
    /// Convert compiled native joints and constraints into a kinematics
    /// mechanism definition for simulation, collision proxies and pose playback.
    pub fn to_mechanism_definition(&self) -> Result<crate::kinematics::Definition> {
        let mut joints = Vec::with_capacity(self.joints.len());
        for joint in &self.joints {
            let kind = match joint.kind.as_str() {
                "fixed" => crate::kinematics::JointKind::Fixed,
                "prismatic" => crate::kinematics::JointKind::Prismatic {
                    axis: joint.axis.unwrap_or([0.0, 0.0, 1.0]),
                },
                "revolute" => crate::kinematics::JointKind::Revolute {
                    axis: joint.axis.unwrap_or([0.0, 0.0, 1.0]),
                },
                other => {
                    return Err(invalid(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Joint `{}` kind `{other}` cannot be converted to a mechanism joint",
                            joint.id
                        ),
                    ));
                }
            };
            joints.push(crate::kinematics::Joint {
                id: joint.id.clone(),
                parent: joint.parent.clone(),
                child: joint.child.clone(),
                parent_frame: crate::kinematics::Frame::default(),
                child_frame: crate::kinematics::Frame::default(),
                kind,
                initial: joint.initial.unwrap_or(0.0),
                limits: joint.limits,
            });
        }
        let mut equations = Vec::new();
        for constraint in &self.constraints {
            if constraint.kind == "gear" {
                let Some(joint_a) = constraint.target_a.clone() else {
                    continue;
                };
                let Some(joint_b) = constraint.target_b.clone() else {
                    continue;
                };
                equations.push(crate::constraints::Equation::Gear {
                    id: constraint.id.clone(),
                    joint_a,
                    joint_b,
                    ratio: constraint.ratio.unwrap_or(1.0),
                    offset: constraint.offset.unwrap_or(0.0),
                    unit_a: "rad".into(),
                    unit_b: "rad".into(),
                    backlash: constraint.backlash.unwrap_or(0.0),
                });
            }
        }
        Ok(crate::kinematics::Definition {
            schema_version: 1,
            joints,
            links: vec![],
            collision: None,
            constraints: if equations.is_empty() {
                None
            } else {
                Some(crate::constraints::Definition {
                    passive_joints: Vec::new(),
                    equations,
                    length_tolerance_m: 1e-6,
                    angle_tolerance_rad: 1e-5,
                })
            },
        })
    }
}

fn default_value(param: &registry::ParamSpec) -> Option<Value> {
    param
        .default
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
}

const COMPOSITE_TOLERANCE_MM: f64 = 1e-5;
const MAX_COMPOSITE_SEGMENTS: usize = 64;
const MAX_PATH_DEPTH: usize = 8;
const MAX_HELIX_TURNS: f64 = 512.0;

fn length_value(value: &Value, resolved: &BTreeMap<String, Typed>, name: &'static str) -> Result<f64> {
    let spec = registry::ParamSpec {
        name,
        ty: registry::ParamType::Length,
        required: true,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    resolve_scalar_unchecked(value, Dim::Length, &spec, resolved)?
        .as_f64()
        .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{name}` must be finite")))
}

fn angle_value(value: &Value, resolved: &BTreeMap<String, Typed>, name: &'static str) -> Result<f64> {
    let spec = registry::ParamSpec {
        name,
        ty: registry::ParamType::Angle,
        required: true,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    resolve_scalar_unchecked(value, Dim::Angle, &spec, resolved)?
        .as_f64()
        .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{name}` must be finite")))
}

fn scalar_value(value: &Value, resolved: &BTreeMap<String, Typed>, name: &'static str) -> Result<f64> {
    let spec = registry::ParamSpec {
        name,
        ty: registry::ParamType::Scalar,
        required: true,
        default: None,
        minimum: None,
        maximum: None,
        description: "",
    };
    resolve_scalar_unchecked(value, Dim::Scalar, &spec, resolved)?
        .as_f64()
        .ok_or_else(|| invalid("INVALID_PARAMETER", format!("`{name}` must be finite")))
}

fn length_vec3(value: &Value, resolved: &BTreeMap<String, Typed>, name: &'static str) -> Result<[f64; 3]> {
    let Some(items) = value.as_array() else {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{name}` must be [x, y, z]"),
        ));
    };
    if items.len() != 3 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{name}` must be [x, y, z]"),
        ));
    }
    Ok([
        length_value(&items[0], resolved, name)?,
        length_value(&items[1], resolved, name)?,
        length_value(&items[2], resolved, name)?,
    ])
}

fn length_vec2(value: &Value, resolved: &BTreeMap<String, Typed>, name: &'static str) -> Result<ProfilePoint> {
    let Some(items) = value.as_array() else {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{name}` must be [x, y]"),
        ));
    };
    if items.len() != 2 {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("`{name}` must be [x, y]"),
        ));
    }
    Ok([
        length_value(&items[0], resolved, name)?,
        length_value(&items[1], resolved, name)?,
    ])
}

fn check_fields(object: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<()> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("{what} has unknown field `{key}`"),
            ));
        }
    }
    Ok(())
}

fn axis_basis(axis: &str) -> Result<([f64; 3], [f64; 3], [f64; 3])> {
    Ok(match axis {
        "z" => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        "-z" => ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
        "x" => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        "-x" => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
        "y" => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        "-y" => ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]),
        _ => {
            return Err(invalid(
                "INVALID_PARAMETER",
                "path axis must be x, y, z, -x, -y or -z",
            ));
        }
    })
}

fn distance3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn frame_point(
    center: [f64; 3],
    radius: f64,
    u: [f64; 3],
    v: [f64; 3],
    angle: f64,
    normal: [f64; 3],
    axial: f64,
) -> [f64; 3] {
    let (sin, cos) = angle.sin_cos();
    [
        center[0] + radius * (cos * u[0] + sin * v[0]) + axial * normal[0],
        center[1] + radius * (cos * u[1] + sin * v[1]) + axial * normal[1],
        center[2] + radius * (cos * u[2] + sin * v[2]) + axial * normal[2],
    ]
}

struct ResolvedPath {
    value: Value,
    start: [f64; 3],
    end: [f64; 3],
    closed: bool,
    segments: usize,
}

fn resolve_tagged_path(value: &Value, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    Ok(resolve_path_any(value, resolved, 0)?.value)
}

fn resolve_path_any(
    value: &Value,
    resolved: &BTreeMap<String, Typed>,
    depth: usize,
) -> Result<ResolvedPath> {
    if depth > MAX_PATH_DEPTH {
        return Err(invalid(
            "INVALID_PARAMETER",
            "composite path nesting is too deep",
        ));
    }
    if value.is_array() {
        let points = resolve_path(value, resolved, "path")?;
        let items = points.as_array().unwrap();
        let coord = |index: usize| -> [f64; 3] {
            let item = items[index].as_array().unwrap();
            [
                item[0].as_f64().unwrap(),
                item[1].as_f64().unwrap(),
                item[2].as_f64().unwrap(),
            ]
        };
        let count = items.len();
        let start = coord(0);
        let end = coord(count - 1);
        return Ok(ResolvedPath {
            value: points,
            start,
            end,
            closed: distance3(start, end) <= 1e-9,
            segments: count - 1,
        });
    }
    let Some(object) = value.as_object() else {
        return Err(invalid(
            "INVALID_PARAMETER",
            "path must be an array of points or a tagged path object",
        ));
    };
    let kind = object.get("kind").and_then(Value::as_str).ok_or_else(|| {
        invalid(
            "INVALID_PARAMETER",
            "tagged path needs a kind (polyline, line, arc, circle, helix, composite)",
        )
    })?;
    match kind {
        "polyline" => {
            check_fields(object, &["kind", "points"], "polyline path")?;
            let Some(items) = object.get("points").and_then(Value::as_array) else {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "polyline path needs points",
                ));
            };
            if items.len() < 2 || items.len() > 256 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "polyline path needs 2 to 256 points",
                ));
            }
            let mut points = Vec::with_capacity(items.len());
            let mut previous: Option<[f64; 3]> = None;
            for item in items {
                let point = length_vec3(item, resolved, "points")?;
                if let Some(prior) = previous
                    && distance3(prior, point) <= 1e-9
                {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        "polyline path has a zero-length segment",
                    ));
                }
                previous = Some(point);
                points.push(json!([point[0], point[1], point[2]]));
            }
            let start = length_vec3(&points[0], resolved, "points")?;
            let end = length_vec3(&points[points.len() - 1], resolved, "points")?;
            Ok(ResolvedPath {
                value: json!({"kind":"polyline","points":points}),
                start,
                end,
                closed: distance3(start, end) <= 1e-9,
                segments: points.len() - 1,
            })
        }
        "line" => {
            check_fields(object, &["kind", "start", "end"], "line path")?;
            let start = length_vec3(
                object.get("start").ok_or_else(|| invalid("INVALID_PARAMETER", "line path needs start"))?,
                resolved,
                "start",
            )?;
            let end = length_vec3(
                object.get("end").ok_or_else(|| invalid("INVALID_PARAMETER", "line path needs end"))?,
                resolved,
                "end",
            )?;
            if distance3(start, end) <= 1e-9 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "line path has zero length",
                ));
            }
            Ok(ResolvedPath {
                value: json!({"kind":"line","start":start,"end":end}),
                start,
                end,
                closed: false,
                segments: 1,
            })
        }
        "arc" => {
            check_fields(
                object,
                &["kind", "center", "radius", "start_angle", "sweep_angle", "axis"],
                "arc path",
            )?;
            let center = length_vec3(
                object.get("center").ok_or_else(|| invalid("INVALID_PARAMETER", "arc path needs center"))?,
                resolved,
                "center",
            )?;
            let radius = length_value(
                object.get("radius").ok_or_else(|| invalid("INVALID_PARAMETER", "arc path needs radius"))?,
                resolved,
                "radius",
            )?;
            if radius <= 0.0 {
                return Err(invalid("INVALID_PARAMETER", "arc radius must be positive"));
            }
            let start_angle = match object.get("start_angle") {
                Some(value) => angle_value(value, resolved, "start_angle")?,
                None => 0.0,
            };
            let sweep_angle = angle_value(
                object.get("sweep_angle").ok_or_else(|| invalid("INVALID_PARAMETER", "arc path needs sweep_angle"))?,
                resolved,
                "sweep_angle",
            )?;
            if sweep_angle.abs() <= 1e-6 || sweep_angle.abs() > 360.0 + 1e-6 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "arc sweep_angle must be non-zero and at most 360 degrees",
                ));
            }
            let axis = object.get("axis").and_then(Value::as_str).unwrap_or("z");
            let (normal, u, v) = axis_basis(axis)?;
            let start_rad = start_angle.to_radians();
            let sweep_rad = sweep_angle.to_radians();
            let start = frame_point(center, radius, u, v, start_rad, normal, 0.0);
            let end = frame_point(center, radius, u, v, start_rad + sweep_rad, normal, 0.0);
            Ok(ResolvedPath {
                value: json!({
                    "kind":"arc","center":center,"radius":radius,
                    "start_angle":start_angle,"sweep_angle":sweep_angle,"axis":axis
                }),
                start,
                end,
                closed: (sweep_angle.abs() - 360.0).abs() <= 1e-6,
                segments: 1,
            })
        }
        "circle" => {
            check_fields(object, &["kind", "center", "radius", "axis"], "circle path")?;
            let center = length_vec3(
                object.get("center").ok_or_else(|| invalid("INVALID_PARAMETER", "circle path needs center"))?,
                resolved,
                "center",
            )?;
            let radius = length_value(
                object.get("radius").ok_or_else(|| invalid("INVALID_PARAMETER", "circle path needs radius"))?,
                resolved,
                "radius",
            )?;
            if radius <= 0.0 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "circle radius must be positive",
                ));
            }
            let axis = object.get("axis").and_then(Value::as_str).unwrap_or("z");
            let (normal, u, v) = axis_basis(axis)?;
            let start = frame_point(center, radius, u, v, 0.0, normal, 0.0);
            Ok(ResolvedPath {
                value: json!({"kind":"circle","center":center,"radius":radius,"axis":axis}),
                start,
                end: start,
                closed: true,
                segments: 1,
            })
        }
        "helix" => {
            check_fields(
                object,
                &[
                    "kind", "center", "radius", "pitch", "height", "handedness",
                    "axis", "start_angle", "lead",
                ],
                "helix path",
            )?;
            let center = length_vec3(
                object.get("center").ok_or_else(|| invalid("INVALID_PARAMETER", "helix path needs center"))?,
                resolved,
                "center",
            )?;
            let radius = length_value(
                object.get("radius").ok_or_else(|| invalid("INVALID_PARAMETER", "helix path needs radius"))?,
                resolved,
                "radius",
            )?;
            let pitch = length_value(
                object.get("pitch").ok_or_else(|| invalid("INVALID_PARAMETER", "helix path needs pitch"))?,
                resolved,
                "pitch",
            )?;
            let height = length_value(
                object.get("height").ok_or_else(|| invalid("INVALID_PARAMETER", "helix path needs height"))?,
                resolved,
                "height",
            )?;
            if radius <= 0.0 || pitch <= 0.0 || height <= 0.0 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "helix radius, pitch and height must be positive",
                ));
            }
            let handedness = object.get("handedness").and_then(Value::as_str).unwrap_or("right");
            let sign = match handedness {
                "right" => 1.0,
                "left" => -1.0,
                _ => {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        "helix handedness must be right or left",
                    ));
                }
            };
            let axis = object.get("axis").and_then(Value::as_str).unwrap_or("z");
            let (normal, u, v) = axis_basis(axis)?;
            let start_angle = match object.get("start_angle") {
                Some(value) => angle_value(value, resolved, "start_angle")?,
                None => 0.0,
            };
            let lead = match object.get("lead") {
                Some(value) => {
                    let lead = length_value(value, resolved, "lead")?;
                    if lead <= 0.0 {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            "helix lead must be positive",
                        ));
                    }
                    Some(lead)
                }
                None => None,
            };
            let advance = lead.unwrap_or(pitch);
            let turns = height / advance;
            if turns > MAX_HELIX_TURNS {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "helix has too many turns; increase lead or reduce height",
                ));
            }
            let start_rad = start_angle.to_radians();
            let end_rad = start_rad + sign * std::f64::consts::TAU * turns;
            let start = frame_point(center, radius, u, v, start_rad, normal, 0.0);
            let end = frame_point(center, radius, u, v, end_rad, normal, height);
            let mut out = json!({
                "kind":"helix","center":center,"radius":radius,"pitch":pitch,
                "height":height,"handedness":handedness,"axis":axis,
                "start_angle":start_angle
            });
            if let Some(lead) = lead {
                out["lead"] = json!(lead);
            }
            Ok(ResolvedPath {
                value: out,
                start,
                end,
                closed: distance3(start, end) <= 1e-9,
                segments: 1,
            })
        }
        "composite" => {
            check_fields(object, &["kind", "segments"], "composite path")?;
            let Some(items) = object.get("segments").and_then(Value::as_array) else {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "composite path needs segments",
                ));
            };
            if items.is_empty() || items.len() > 16 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "composite path needs 1 to 16 segments",
                ));
            }
            let mut segments = Vec::with_capacity(items.len());
            let mut total_segments = 0usize;
            let mut previous_end: Option<[f64; 3]> = None;
            let mut first_start = [0.0; 3];
            for (index, item) in items.iter().enumerate() {
                let segment = resolve_path_any(item, resolved, depth + 1)?;
                total_segments += segment.segments;
                if total_segments > MAX_COMPOSITE_SEGMENTS {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        "composite path has too many segments",
                    ));
                }
                if index == 0 {
                    first_start = segment.start;
                }
                if let Some(prior) = previous_end {
                    let gap = distance3(prior, segment.start);
                    if gap > COMPOSITE_TOLERANCE_MM {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!(
                                "composite path segments {} and {index} do not meet: gap {gap:.6} mm exceeds {COMPOSITE_TOLERANCE_MM} mm",
                                index - 1
                            ),
                        ));
                    }
                }
                previous_end = Some(segment.end);
                segments.push(segment.value);
            }
            let end = previous_end.unwrap();
            Ok(ResolvedPath {
                value: json!({"kind":"composite","segments":segments}),
                start: first_start,
                end,
                closed: distance3(first_start, end) <= COMPOSITE_TOLERANCE_MM,
                segments: total_segments,
            })
        }
        other => Err(invalid(
            "INVALID_PARAMETER",
            format!(
                "tagged path kind `{other}` must be polyline, line, arc, circle, helix or composite"
            ),
        )),
    }
}

fn profile_points_2d(profile: &Value, name: &'static str) -> Result<Vec<ProfilePoint>> {
    let Some(items) = profile.get("points").and_then(Value::as_array) else {
        return Err(invalid("INVALID_PROFILE", format!("{name} profile needs points")));
    };
    let mut points = Vec::with_capacity(items.len());
    for item in items {
        let Some(pair) = item.as_array() else {
            return Err(invalid("INVALID_PROFILE", "profile point must be [x, y]"));
        };
        if pair.len() != 2 {
            return Err(invalid("INVALID_PROFILE", "profile point must be [x, y]"));
        }
        points.push([
            pair[0]
                .as_f64()
                .ok_or_else(|| invalid("INVALID_PROFILE", "profile point must be finite"))?,
            pair[1]
                .as_f64()
                .ok_or_else(|| invalid("INVALID_PROFILE", "profile point must be finite"))?,
        ]);
    }
    Ok(points)
}

fn bezier_at(points: &[ProfilePoint], t: f64) -> ProfilePoint {
    let mut work = points.to_vec();
    for level in (1..work.len()).rev() {
        for index in 0..level {
            work[index] = [
                work[index][0] * (1.0 - t) + work[index + 1][0] * t,
                work[index][1] * (1.0 - t) + work[index + 1][1] * t,
            ];
        }
    }
    work[0]
}

fn sample_bezier(points: &[ProfilePoint]) -> Vec<ProfilePoint> {
    (0..=64)
        .map(|index| bezier_at(points, index as f64 / 64.0))
        .collect()
}

fn dedup_loop(mut points: Vec<ProfilePoint>) -> Vec<ProfilePoint> {
    let close = |a: ProfilePoint, b: ProfilePoint| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() <= 1e-9;
    points.dedup_by(|a, b| close(*a, *b));
    while points.len() > 1 && close(points[0], points[points.len() - 1]) {
        points.pop();
    }
    points
}

fn validate_curve_loop(points: Vec<ProfilePoint>, what: &str) -> Result<()> {
    let points = dedup_loop(points);
    if points.len() < 3 {
        return Err(invalid(
            "INVALID_PROFILE",
            format!("{what} profile needs a closed loop with at least three distinct points"),
        ));
    }
    if signed_area(&points).abs() <= 1e-9 {
        return Err(invalid(
            "INVALID_PROFILE",
            format!("{what} profile encloses no area"),
        ));
    }
    if loop_self_intersects(&points) {
        return Err(invalid(
            "INVALID_PROFILE",
            format!("{what} profile self-intersects"),
        ));
    }
    Ok(())
}

fn resolve_bezier_loop(profile: &Map<String, Value>, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    check_fields(profile, &["kind", "points", "closed", "holes"], "bezier profile")?;
    let Some(items) = profile.get("points").and_then(Value::as_array) else {
        return Err(invalid("INVALID_PROFILE", "bezier profile needs points"));
    };
    if items.len() < 2 || items.len() > 64 {
        return Err(invalid(
            "INVALID_PROFILE",
            "bezier profile needs 2 to 64 control points",
        ));
    }
    let points: Vec<ProfilePoint> = items
        .iter()
        .map(|item| length_vec2(item, resolved, "points"))
        .collect::<Result<_>>()?;
    let closed = match profile.get("closed") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "INVALID_PROFILE",
                "bezier closed must be a boolean",
            ));
        }
    };
    let first = points[0];
    let last = points[points.len() - 1];
    let geometric_close = ((first[0] - last[0]).powi(2) + (first[1] - last[1]).powi(2)).sqrt() <= 1e-6;
    if !closed && !geometric_close {
        return Err(invalid(
            "INVALID_PROFILE",
            "bezier profile is open; set closed or repeat the first point",
        ));
    }
    validate_curve_loop(sample_bezier(&points), "bezier")?;
    let mut out = json!({"kind":"bezier","points":points});
    if !closed {
        out["closed"] = json!(false);
    }
    Ok(out)
}

fn resolve_bspline_loop(profile: &Map<String, Value>, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    check_fields(
        profile,
        &["kind", "points", "degree", "closed", "periodic", "holes"],
        "bspline profile",
    )?;
    let Some(items) = profile.get("points").and_then(Value::as_array) else {
        return Err(invalid("INVALID_PROFILE", "bspline profile needs points"));
    };
    if items.len() < 3 || items.len() > 128 {
        return Err(invalid(
            "INVALID_PROFILE",
            "bspline profile needs 3 to 128 points",
        ));
    }
    let mut points: Vec<ProfilePoint> = items
        .iter()
        .map(|item| length_vec2(item, resolved, "points"))
        .collect::<Result<_>>()?;
    let degree = match profile.get("degree") {
        None => 3.0,
        Some(Value::Number(value)) => value.as_f64().unwrap_or(f64::NAN),
        Some(_) => {
            return Err(invalid(
                "INVALID_PROFILE",
                "bspline degree must be 2 or 3",
            ));
        }
    };
    if !degree.is_finite() || degree.fract() != 0.0 || !(2.0..=3.0).contains(&degree) {
        return Err(invalid(
            "INVALID_PROFILE",
            "bspline degree must be 2 or 3",
        ));
    }
    let periodic = match profile.get("periodic") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "INVALID_PROFILE",
                "bspline periodic must be a boolean",
            ));
        }
    };
    let closed = match profile.get("closed") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "INVALID_PROFILE",
                "bspline closed must be a boolean",
            ));
        }
    };
    if periodic && !closed {
        return Err(invalid(
            "INVALID_PROFILE",
            "periodic bspline profile cannot be open",
        ));
    }
    let close = |a: ProfilePoint, b: ProfilePoint| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() <= 1e-6;
    if periodic && points.len() > 3 && close(points[0], points[points.len() - 1]) {
        points.pop();
    }
    let geometric_close = close(points[0], points[points.len() - 1]);
    if !periodic && !closed && !geometric_close {
        return Err(invalid(
            "INVALID_PROFILE",
            "bspline profile is open; set closed, periodic or repeat the first point",
        ));
    }
    let sample = if periodic {
        let mut sampled = points.clone();
        sampled.push(points[0]);
        sampled
    } else {
        points.clone()
    };
    validate_curve_loop(sample, "bspline")?;
    let mut out = json!({
        "kind":"bspline","points":points,"degree":degree as u32,"periodic":periodic
    });
    if !closed {
        out["closed"] = json!(false);
    }
    Ok(out)
}

fn resolve_loop_ext(value: &Value, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    let Some(profile) = value.as_object() else {
        return Err(invalid("INVALID_PROFILE", "profile must be an object"));
    };
    match profile.get("kind").and_then(Value::as_str) {
        Some("bezier") => resolve_bezier_loop(profile, resolved),
        Some("bspline") => resolve_bspline_loop(profile, resolved),
        Some("polygon" | "rectangle" | "circle" | "slot") => {
            resolve_profile_loop(value, resolved)
        }
        _ => Err(invalid(
            "INVALID_PROFILE",
            "profile kind must be polygon, rectangle, circle, slot, bezier or bspline",
        )),
    }
}

fn sample_loop_ext(profile: &Value) -> Result<Vec<ProfilePoint>> {
    let kind = profile["kind"].as_str().unwrap_or_default();
    match kind {
        "bezier" => {
            let points = profile_points_2d(profile, "bezier")?;
            Ok(sample_bezier(&points))
        }
        "bspline" => {
            let points = profile_points_2d(profile, "bspline")?;
            let mut sampled = points.clone();
            if profile["periodic"].as_bool().unwrap_or(false) {
                sampled.push(points[0]);
            }
            Ok(sampled)
        }
        _ => sample_loop(profile),
    }
}

fn resolve_profile_ext(value: &Value, resolved: &BTreeMap<String, Typed>) -> Result<Value> {
    let mut outer = resolve_loop_ext(value, resolved)?;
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
        let outer_points = sample_loop_ext(&outer)?;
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
            let resolved_hole = resolve_loop_ext(hole, resolved)?;
            let points = sample_loop_ext(&resolved_hole)?;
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

fn resolve_sections_ext(
    value: &Value,
    resolved: &BTreeMap<String, Typed>,
    label: &'static str,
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
    let mut out = Vec::with_capacity(sections.len());
    let mut previous: Option<[f64; 3]> = None;
    for (index, section) in sections.iter().enumerate() {
        let Some(object) = section.as_object() else {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}[{index}]` must be an object"),
            ));
        };
        check_fields(
            object,
            &["profile", "at", "rotation", "scale", "alignment", "center"],
            &format!("`{label}[{index}]`"),
        )?;
        let Some(profile) = object.get("profile") else {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("`{label}[{index}]` needs a profile"),
            ));
        };
        let profile = resolve_profile_ext(profile, resolved)?;
        let at = match object.get("at") {
            Some(value) => {
                let items = value.as_array().ok_or_else(|| {
                    invalid(
                        "INVALID_PARAMETER",
                        format!("`{label}[{index}].at` must be [x, y, z]"),
                    )
                })?;
                if items.len() != 3 {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("`{label}[{index}].at` must be [x, y, z]"),
                    ));
                }
                [
                    length_value(&items[0], resolved, "at")?,
                    length_value(&items[1], resolved, "at")?,
                    length_value(&items[2], resolved, "at")?,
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
        let mut entry = json!({"profile":profile,"at":[at[0],at[1],at[2]]});
        if let Some(value) = object.get("rotation") {
            let rotation = angle_value(value, resolved, "rotation")?;
            entry["rotation"] = json!(rotation);
        }
        if let Some(value) = object.get("scale") {
            let scale = scalar_value(value, resolved, "scale")?;
            if scale <= 0.0 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "loft section scale must be positive",
                ));
            }
            entry["scale"] = json!(scale);
        }
        if let Some(value) = object.get("alignment") {
            let alignment = value.as_str().ok_or_else(|| {
                invalid(
                    "INVALID_PARAMETER",
                    "loft section alignment must be raw or center",
                )
            })?;
            if alignment != "raw" && alignment != "center" {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    "loft section alignment must be raw or center",
                ));
            }
            entry["alignment"] = json!(alignment);
        }
        if let Some(value) = object.get("center") {
            let center = length_vec2(value, resolved, "center")?;
            entry["center"] = json!([center[0], center[1]]);
        }
        out.push(entry);
    }
    Ok(Value::Array(out))
}

struct PathLimits {
    radius: Option<f64>,
    lead: Option<f64>,
    has_axis: bool,
    closed_circle: bool,
}

/// Conservative plan-time curvature limits for a resolved sweep path. The
/// worker still runs OCCT's exact self-interference check; these limits reject
/// clear self-intersections before geometry is built.
fn path_limits(path: &Value) -> PathLimits {
    let mut limits = PathLimits {
        radius: None,
        lead: None,
        has_axis: false,
        closed_circle: false,
    };
    let Some(object) = path.as_object() else {
        return limits;
    };
    match object.get("kind").and_then(Value::as_str) {
        Some("arc") => {
            limits.radius = object.get("radius").and_then(Value::as_f64);
            limits.closed_circle = object
                .get("sweep_angle")
                .and_then(Value::as_f64)
                .is_some_and(|sweep| (sweep.abs() - 360.0).abs() <= 1e-6);
        }
        Some("circle") => {
            limits.radius = object.get("radius").and_then(Value::as_f64);
            limits.has_axis = true;
            limits.closed_circle = true;
        }
        Some("helix") => {
            limits.radius = object.get("radius").and_then(Value::as_f64);
            let pitch = object.get("pitch").and_then(Value::as_f64);
            let lead = object.get("lead").and_then(Value::as_f64).or(pitch);
            limits.lead = lead;
            limits.has_axis = true;
        }
        Some("composite") => {
            if let Some(segments) = object.get("segments").and_then(Value::as_array) {
                for segment in segments {
                    let child = path_limits(segment);
                    if let Some(radius) = child.radius {
                        limits.radius = Some(match limits.radius {
                            Some(current) => current.min(radius),
                            None => radius,
                        });
                    }
                    if let Some(lead) = child.lead {
                        limits.lead = Some(match limits.lead {
                            Some(current) => current.min(lead),
                            None => lead,
                        });
                    }
                }
            }
        }
        _ => {}
    }
    limits
}

struct ProfileExtents {
    min_x: f64,
    max_y: f64,
    min_y: f64,
}

fn profile_extents(profile: &Value) -> Result<ProfileExtents> {
    let points = sample_loop_ext(profile)?;
    let mut extents = ProfileExtents {
        min_x: f64::INFINITY,
        max_y: f64::NEG_INFINITY,
        min_y: f64::INFINITY,
    };
    for point in points {
        extents.min_x = extents.min_x.min(point[0]);
        extents.max_y = extents.max_y.max(point[1]);
        extents.min_y = extents.min_y.min(point[1]);
    }
    if !extents.min_x.is_finite() || !extents.max_y.is_finite() {
        return Err(invalid("INVALID_PROFILE", "profile has no finite extents"));
    }
    Ok(extents)
}

pub(super) fn resolve_feature_params(
    feature: &Feature,
    spec: &registry::OperationSpec,
    resolved: &BTreeMap<String, Typed>,
) -> Result<Value> {
    let mut output = Map::new();
    for param in spec.params {
        let value = feature
            .params
            .get(param.name)
            .cloned()
            .or_else(|| {
                // A depth on its own asks for a blind hole; the `through`
                // default must not override it.
                let blind = param.name == "through"
                    && matches!(feature.kind.as_str(), "hole" | "hole_pattern")
                    && feature.params.get("depth").is_some_and(|depth| !depth.is_null());
                if blind { Some(json!(false)) } else { default_value(param) }
            });
        let Some(value) = value else {
            if param.required {
                return Err(invalid(
                    "MISSING_PARAMETER",
                    format!("Feature `{}` requires `{}`", feature.id, param.name),
                )
                .with_details(json!({"feature":feature.id,"parameter":param.name})));
            }
            continue;
        };
        let value = match param.ty {
            registry::ParamType::Path if value.is_object() => {
                resolve_tagged_path(&value, &resolved)
            }
            registry::ParamType::Profile => resolve_profile_ext(&value, &resolved),
            registry::ParamType::Sections => resolve_sections_ext(&value, &resolved, param.name),
            _ => resolve_param(&value, param.ty, param, &resolved),
        }
        .map_err(|error| {
            error.with_details(json!({
                "feature":feature.id,
                "kind":feature.kind,
                "parameter":param.name,
            }))
        })?;
        output.insert(param.name.into(), value);
    }
    if feature.kind == "hole_pattern" {
        let columns = output.get("columns").and_then(Value::as_u64).unwrap_or(1);
        let rows = output.get("rows").and_then(Value::as_u64).unwrap_or(1);
        for (count, spacing) in [(columns, "spacing_x"), (rows, "spacing_y")] {
            if count > 1
                && output
                    .get(spacing)
                    .and_then(Value::as_f64)
                    .is_none_or(|value| value <= 0.0)
            {
                return Err(invalid(
                    "MISSING_PARAMETER",
                    format!(
                        "Feature `{}` needs positive `{spacing}` for a {count}-hole row",
                        feature.id
                    ),
                )
                .with_details(json!({"feature":feature.id,"parameter":spacing})));
            }
        }
    }
    if feature.kind == "sweep" {
        let frame = output
            .get("frame")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        if !matches!(frame, "auto" | "radial" | "fixed") {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("Feature `{}` sweep frame must be auto, radial or fixed", feature.id),
            )
            .with_details(json!({"feature":feature.id,"kind":feature.kind,"parameter":"frame"})));
        }
        let twist = output.get("twist").and_then(Value::as_f64).unwrap_or(0.0);
        if !twist.is_finite() || twist.abs() > 36000.0 {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("Feature `{}` sweep twist is out of range", feature.id),
            )
            .with_details(json!({"feature":feature.id,"kind":feature.kind,"parameter":"twist"})));
        }
        if let (Some(profile), Some(path)) = (output.get("profile"), output.get("path")) {
            let fail = |parameter: &'static str, code: &str, message: String| {
                invalid(code, message).with_details(json!({
                    "feature":feature.id,"kind":feature.kind,"parameter":parameter
                }))
            };
            let has_holes = profile
                .get("holes")
                .and_then(Value::as_array)
                .is_some_and(|holes| !holes.is_empty());
            let closed_circle = path_limits(path).closed_circle;
            if (frame != "auto" || twist.abs() > 1e-9) && has_holes {
                return Err(fail(
                    "profile",
                    "INVALID_PARAMETER",
                    format!(
                        "Feature `{}` section-based sweep does not support inner profile loops",
                        feature.id
                    ),
                ));
            }
            let limits = path_limits(path);
            if frame == "radial" && !limits.has_axis {
                return Err(fail(
                    "frame",
                    "INVALID_PARAMETER",
                    format!(
                        "Feature `{}` radial sweep frame requires a single helix or circle path",
                        feature.id
                    ),
                ));
            }
            if frame == "radial"
                && let Some(radius) = limits.radius
            {
                let extents = profile_extents(profile).map_err(|error| {
                    error.with_details(json!({
                        "feature":feature.id,"kind":feature.kind,"parameter":"profile"
                    }))
                })?;
                if radius + extents.min_x <= 1e-6 {
                    return Err(fail(
                        "profile",
                        "INVALID_PARAMETER",
                        format!(
                            "Feature `{}` radial sweep self-intersects: profile min x {:.6} mm reaches the path axis for path radius {:.6} mm",
                            feature.id, extents.min_x, radius
                        ),
                    ));
                }
                if let Some(lead) = limits.lead {
                    let axial_extent = extents.max_y - extents.min_y;
                    if axial_extent > lead + 1e-6 {
                        return Err(fail(
                            "profile",
                            "INVALID_PARAMETER",
                            format!(
                                "Feature `{}` helical sweep self-intersects: profile axial extent {:.6} mm exceeds helix lead {:.6} mm; adjacent turns overlap",
                                feature.id, axial_extent, lead
                            ),
                        ));
                    }
                }
            }
            if closed_circle && (frame != "auto" || twist.abs() > 1e-9) {
                return Err(fail(
                    "frame",
                    "INVALID_PARAMETER",
                    format!(
                        "Feature `{}` closed-path sweep needs frame `auto` and zero twist; explicit frames and twist need an open path",
                        feature.id
                    ),
                ));
            }
        }
    }
    if feature.kind == "loft" {
        let has_guide = output.get("guide").is_some_and(|value| !value.is_null());
        if has_guide {
            if let Some(sections) = output.get("sections").and_then(Value::as_array) {
                for (index, section) in sections.iter().enumerate() {
                    let has_holes = section
                        .get("profile")
                        .and_then(|profile| profile.get("holes"))
                        .and_then(Value::as_array)
                        .is_some_and(|holes| !holes.is_empty());
                    if has_holes {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!(
                                "Feature `{}` guided loft section {index} has inner loops; guided lofts need single outer loops",
                                feature.id
                            ),
                        )
                        .with_details(json!({"feature":feature.id,"kind":feature.kind,"parameter":"guide"})));
                    }
                }
            }
        }
    }
    if feature.kind == "pattern" {
        let fail = |parameter: &'static str, code: &str, message: String| {
            invalid(code, message).with_details(json!({
                "feature":feature.id,"kind":feature.kind,"parameter":parameter
            }))
        };
        let kind = output.get("kind").and_then(Value::as_str).unwrap_or("");
        let count = output.get("count").and_then(Value::as_u64).unwrap_or(0);
        if !(2..=64).contains(&count) {
            return Err(fail(
                "count",
                "INVALID_PARAMETER",
                format!(
                    "Feature `{}` pattern count must be an integer from 2 to 64",
                    feature.id
                ),
            ));
        }
        match kind {
            "circular" => {
                if !output.contains_key("angle") {
                    output.insert("angle".into(), json!(360.0 / count as f64));
                }
                let angle = output.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                if !angle.is_finite() || angle.abs() <= 1e-9 {
                    return Err(fail(
                        "angle",
                        "INVALID_PARAMETER",
                        format!(
                            "Feature `{}` circular pattern angle must be non-zero and finite",
                            feature.id
                        ),
                    ));
                }
            }
            "linear" => {
                let step = output
                    .get("step")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_f64)
                            .map(f64::abs)
                            .fold(0.0_f64, f64::max)
                    })
                    .unwrap_or(0.0);
                if step <= 1e-9 {
                    return Err(fail(
                        "step",
                        "INVALID_PARAMETER",
                        format!("Feature `{}` linear pattern step must be non-zero", feature.id),
                    ));
                }
            }
            "path" => {
                if !output.contains_key("path") {
                    return Err(fail(
                        "path",
                        "MISSING_PARAMETER",
                        format!("Feature `{}` path pattern needs a path", feature.id),
                    ));
                }
            }
            _ => {
                return Err(fail(
                    "kind",
                    "INVALID_PARAMETER",
                    format!(
                        "Feature `{}` pattern kind must be circular, linear or path",
                        feature.id
                    ),
                ));
            }
        }
    }
    if feature.kind == "thread" {
        let fail = |parameter: &'static str, message: String| {
            invalid("INVALID_PARAMETER", message).with_details(json!({
                "feature":feature.id,"kind":feature.kind,"parameter":parameter
            }))
        };
        let diameter = output.get("diameter").and_then(Value::as_f64).unwrap_or(0.0);
        if !diameter.is_finite() || diameter <= 0.0 {
            return Err(fail("diameter", format!("Feature `{}` thread diameter must be positive", feature.id)));
        }
        let pitch = output.get("pitch").and_then(Value::as_f64).unwrap_or(0.0);
        if !pitch.is_finite() || pitch <= 0.0 {
            return Err(fail("pitch", format!("Feature `{}` thread pitch must be positive", feature.id)));
        }
        let length = output.get("length").and_then(Value::as_f64).unwrap_or(0.0);
        if !length.is_finite() || length <= 0.0 {
            return Err(fail("length", format!("Feature `{}` thread length must be positive", feature.id)));
        }
        let depth = output.get("depth").and_then(Value::as_f64).unwrap_or(0.0);
        if !depth.is_finite() || depth <= 0.0 || depth >= diameter / 2.0 {
            return Err(fail(
                "depth",
                format!(
                    "Feature `{}` thread depth must be positive and less than half the major diameter",
                    feature.id
                ),
            ));
        }
        let starts = output.get("starts").and_then(Value::as_u64).unwrap_or(1);
        if !(1..=8).contains(&starts) {
            return Err(fail("starts", format!("Feature `{}` thread starts must be between 1 and 8", feature.id)));
        }
        let handedness = output.get("handedness").and_then(Value::as_str).unwrap_or("right");
        if handedness != "right" && handedness != "left" {
            return Err(fail("handedness", format!("Feature `{}` thread handedness must be right or left", feature.id)));
        }
        let turns = length / (pitch * starts as f64);
        if !turns.is_finite() || turns > MAX_HELIX_TURNS {
            return Err(fail(
                "length",
                format!("Feature `{}` thread has too many turns; increase pitch or reduce length", feature.id),
            ));
        }
    }
    if feature.kind == "transform"
        && let Some(mirror) = output.get("mirror").and_then(Value::as_str)
        && !matches!(mirror, "x" | "y" | "z")
    {
        return Err(invalid(
            "INVALID_PARAMETER",
            format!("Feature `{}` transform mirror must be x, y or z", feature.id),
        )
        .with_details(json!({"feature":feature.id,"kind":feature.kind,"parameter":"mirror"})));
    }
    if feature.kind == "extrude" {
        let through = output
            .get("through")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let height = output.get("height").and_then(Value::as_f64);
        let symmetric = output
            .get("symmetric")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let until = output.get("until").and_then(Value::as_str);
        if let Some(until) = until
            && until != "top"
            && until != "bottom"
        {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!("Feature `{}` until must be top or bottom", feature.id),
            )
            .with_details(json!({"feature":feature.id,"parameter":"until"})));
        }
        let end_modes = [through, until.is_some()]
            .into_iter()
            .filter(|v| *v)
            .count()
            + usize::from(symmetric);
        if end_modes > 1 {
            return Err(invalid(
                "INVALID_PARAMETER",
                format!(
                    "Feature `{}` can use only one of height modes: through, until, or symmetric",
                    feature.id
                ),
            )
            .with_details(json!({"feature":feature.id,"parameter":"through"})));
        }
        if !through && until.is_none() && height.is_none_or(|value| value <= 0.0) {
            return Err(invalid(
                "MISSING_PARAMETER",
                format!(
                    "Feature `{}` needs a positive height unless through or until is set",
                    feature.id
                ),
            )
            .with_details(json!({"feature":feature.id,"parameter":"height"})));
        }
    }
    Ok(Value::Object(output))
}
