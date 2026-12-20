//! Candidate STEP self-round-trip importer.
//!
//! The candidate exporter records an exact JSON geometry descriptor in a
//! valid STEP `/* ... */` comment. Import parses that descriptor and rebuilds
//! the original analytic shapes, occurrence placement, colours and hierarchy
//! without tessellation loss.

use crate::WorkerError;
use crate::booleans::{BooleanBoxShape, BooleanCell, BooleanFace, BooleanOperand};
use crate::compound::CompoundShape;
use crate::features::{FeatureBoxKind, FeatureBoxShape};
use crate::finish::{
    ChamferedBoxShape, ChamferedHoledBoxShape, FilletedExtrudeShape, ProfiledBoxKind,
    ProfiledBoxShape, ProfiledHole,
};
use crate::geometry::{BoxShape, Mat3, Pose};
use crate::imported::ImportedShape;
use crate::primitives::{
    Axis, ConeShape, CylinderShape, CylinderWithHoleShape, HoleSpec, HoledBoxShape, Shape,
    SphereShape,
};
use crate::profile::{ExtrudeShape, Profile, ProfileLoop, ProfileSegment, RevolveShape};
use crate::rotor::{CircularBladesShape, RotorShape};
use crate::shell::ShellBoxShape;
use crate::sweep_loft::{LoftSection, LoftShape, SweepCylinder, SweepPiece, SweepShape, TorusArc};
use crate::thread::{HelixGroove, ThreadedCylinderShape};
use crate::transform::TransformedShape;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

const METADATA_MARKER: &str = "/* CADPAD_STEP_METADATA v1 ";
const METADATA_END: &str = " */";

/// True when `shape` is, or is built from, a general kernel B-rep. Such shapes
/// are re-imported by decoding the STEP topology rather than from metadata.
pub(crate) fn contains_brep(shape: &Shape) -> bool {
    match shape {
        Shape::Brep(_) => true,
        Shape::Transformed(transformed) => contains_brep(&transformed.inner),
        Shape::Compound(compound) => compound
            .shapes
            .iter()
            .chain(compound.cuts.iter())
            .any(contains_brep),
        _ => false,
    }
}

/// Marker used by the STEP writer to embed the machine-readable metadata.
pub(crate) fn metadata_marker() -> &'static str {
    METADATA_MARKER
}

/// Escape a JSON payload so it can never terminate the surrounding STEP
/// comment early. `\/` is a valid JSON escape for `/`.
pub(crate) fn escape_comment_json(json: &str) -> String {
    json.replace("*/", "*\\/")
}

fn step_error(feature_id: &str, message: impl Into<String>) -> WorkerError {
    WorkerError::new("STEP_INVALID_SOLID", message).feature(feature_id)
}

fn invalid_metadata(message: impl Into<String>) -> String {
    message.into()
}

fn safe_asset_key(asset: &str) -> bool {
    if asset.is_empty() || asset.starts_with('/') || asset.contains('\\') || asset.contains('\0') {
        return false;
    }
    asset
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\0'))
}

fn num(value: &Value, label: &str) -> Result<f64, String> {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| invalid_metadata(format!("`{label}` must be a finite number")))
}

fn arr2(value: &Value, label: &str) -> Result<[f64; 2], String> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 2)
        .ok_or_else(|| invalid_metadata(format!("`{label}` must be a 2-element array")))?;
    Ok([num(&items[0], label)?, num(&items[1], label)?])
}

fn arr3(value: &Value, label: &str) -> Result<[f64; 3], String> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 3)
        .ok_or_else(|| invalid_metadata(format!("`{label}` must be a 3-element array")))?;
    Ok([
        num(&items[0], label)?,
        num(&items[1], label)?,
        num(&items[2], label)?,
    ])
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_metadata(format!("missing string `{key}`")))
}

fn str_field_opt<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(invalid_metadata(format!("`{key}` must be a string"))),
    }
}

fn axis_field(value: &Value, label: &str) -> Result<Axis, String> {
    let text = value
        .as_str()
        .ok_or_else(|| invalid_metadata(format!("`{label}` must be an axis string")))?;
    Axis::parse(text).ok_or_else(|| invalid_metadata(format!("unknown axis `{text}`")))
}

fn matrix3(value: &Value, label: &str) -> Result<Mat3, String> {
    let rows = value
        .as_array()
        .filter(|rows| rows.len() == 3)
        .ok_or_else(|| invalid_metadata(format!("`{label}` must be a 3x3 matrix")))?;
    let mut out = [[0.0; 3]; 3];
    for (row_index, row) in rows.iter().enumerate() {
        let cells = row
            .as_array()
            .filter(|cells| cells.len() == 3)
            .ok_or_else(|| invalid_metadata(format!("`{label}` rows must have 3 values")))?;
        for (col_index, cell) in cells.iter().enumerate() {
            out[row_index][col_index] = num(cell, label)?;
        }
    }
    Ok(Mat3(out))
}

fn pose_from_json(value: &Value) -> Result<Pose, String> {
    let rotation = match value.get("rotation") {
        None | Some(Value::Null) => Mat3::IDENTITY,
        Some(rotation) => matrix3(rotation, "pose.rotation")?,
    };
    let translation = match value.get("translation") {
        None | Some(Value::Null) => [0.0; 3],
        Some(translation) => arr3(translation, "pose.translation")?,
    };
    Ok(Pose {
        rotation,
        translation,
    })
}

fn matrix4_json(pose: Pose) -> Value {
    json!([
        [
            pose.rotation.0[0][0],
            pose.rotation.0[0][1],
            pose.rotation.0[0][2],
            pose.translation[0]
        ],
        [
            pose.rotation.0[1][0],
            pose.rotation.0[1][1],
            pose.rotation.0[1][2],
            pose.translation[1]
        ],
        [
            pose.rotation.0[2][0],
            pose.rotation.0[2][1],
            pose.rotation.0[2][2],
            pose.translation[2]
        ],
        [0.0, 0.0, 0.0, 1.0]
    ])
}

// ---------------------------------------------------------------------------
// Shape encode
// ---------------------------------------------------------------------------

fn hole_json(hole: &HoleSpec) -> Value {
    json!({
        "feature_id": hole.feature_id,
        "at": hole.at,
        "radius": hole.radius,
        "axis": hole.axis.as_str(),
        "through": hole.through,
        "depth": hole.depth,
    })
}

fn loop_json(profile_loop: &ProfileLoop) -> Value {
    let segments = profile_loop
        .segments
        .iter()
        .map(|segment| match segment {
            ProfileSegment::Line { start, end } => json!({
                "kind": "line",
                "start": start,
                "end": end,
            }),
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => json!({
                "kind": "arc",
                "center": center,
                "radius": radius,
                "start_angle": start_angle,
                "sweep": sweep,
                "start": start,
                "end": end,
            }),
        })
        .collect::<Vec<_>>();
    json!({"segments": segments})
}

fn profile_json(profile: &Profile) -> Value {
    json!({
        "outer": loop_json(&profile.outer),
        "holes": profile.holes.iter().map(loop_json).collect::<Vec<_>>(),
    })
}

fn extrude_json(extrude: &ExtrudeShape) -> Value {
    json!({
        "profile": profile_json(&extrude.profile),
        "at": extrude.at,
        "axis": extrude.axis.as_str(),
        "height": extrude.height,
        "start_offset": extrude.start_offset,
        "feature_id": extrude.feature_id,
    })
}

pub(crate) fn shape_descriptor(shape: &Shape) -> Value {
    match shape {
        Shape::Box(shape) => json!({
            "kind": "box",
            "min": shape.min,
            "max": shape.max,
            "feature_id": shape.feature_id,
        }),
        Shape::BoxWithHoles(shape) => json!({
            "kind": "box_with_holes",
            "base": shape_descriptor(&Shape::Box(shape.base.clone())),
            "hole": hole_json(&shape.hole),
        }),
        Shape::FeatureBox(shape) => {
            let kind = match &shape.kind {
                FeatureBoxKind::Counterbore { radius, depth } => json!({
                    "kind": "counterbore",
                    "radius": radius,
                    "depth": depth,
                }),
                FeatureBoxKind::Countersink {
                    radius,
                    angle_degrees,
                    depth,
                } => json!({
                    "kind": "countersink",
                    "radius": radius,
                    "angle_degrees": angle_degrees,
                    "depth": depth,
                }),
                FeatureBoxKind::Pocket { size, at, depth } => json!({
                    "kind": "pocket",
                    "size": size,
                    "at": at,
                    "depth": depth,
                }),
                FeatureBoxKind::Offset { distance } => json!({
                    "kind": "offset",
                    "distance": distance,
                }),
            };
            json!({
                "kind": "feature_box",
                "base": shape_descriptor(&Shape::Box(shape.base.clone())),
                "feature_id": shape.feature_id,
                "hole": shape.hole.as_ref().map(hole_json),
                "feature_kind": kind,
            })
        }
        Shape::Cylinder(shape) => json!({
            "kind": "cylinder",
            "base": shape.base,
            "radius": shape.radius,
            "height": shape.height,
            "axis": shape.axis.as_str(),
            "feature_id": shape.feature_id,
        }),
        Shape::CylinderWithHole(shape) => json!({
            "kind": "cylinder_with_hole",
            "cylinder": shape_descriptor(&Shape::Cylinder(shape.cylinder.clone())),
            "hole": hole_json(&shape.hole),
        }),
        Shape::Sphere(shape) => json!({
            "kind": "sphere",
            "center": shape.center,
            "radius": shape.radius,
            "feature_id": shape.feature_id,
        }),
        Shape::Cone(shape) => json!({
            "kind": "cone",
            "base": shape.base,
            "bottom_radius": shape.bottom_radius,
            "top_radius": shape.top_radius,
            "height": shape.height,
            "axis": shape.axis.as_str(),
            "feature_id": shape.feature_id,
        }),
        Shape::Extrude(shape) => json!({
            "kind": "extrude",
            "extrude": extrude_json(shape),
        }),
        Shape::Revolve(shape) => json!({
            "kind": "revolve",
            "profile": profile_json(&shape.profile),
            "at": shape.at,
            "axis": shape.axis.as_str(),
            "feature_id": shape.feature_id,
        }),
        Shape::Sweep(shape) => {
            let pieces = shape
                .pieces
                .iter()
                .map(|piece| match piece {
                    SweepPiece::Cylinder(segment) => json!({
                        "kind": "cylinder",
                        "base": segment.base,
                        "direction": segment.direction,
                        "radius": segment.radius,
                        "height": segment.height,
                    }),
                    SweepPiece::Arc(arc) => json!({
                        "kind": "arc",
                        "center": arc.center,
                        "axis": arc.axis.as_str(),
                        "radius": arc.radius,
                        "profile_radius": arc.profile_radius,
                        "start_angle": arc.start_angle,
                        "sweep_angle": arc.sweep_angle,
                    }),
                })
                .collect::<Vec<_>>();
            json!({
                "kind": "sweep",
                "feature_id": shape.feature_id,
                "pieces": pieces,
            })
        }
        Shape::HelixSweep(shape) => json!({
            "kind": "unsupported",
            "shape": "helix_sweep",
            "feature_id": shape.feature_id,
        }),
        Shape::ThreadedCylinder(shape) => json!({
            "kind": "threaded_cylinder",
            "cylinder": shape_descriptor(&Shape::Cylinder(shape.cylinder.clone())),
            "bore": shape.bore,
            "additive": shape.additive,
            "primary_feature_id": shape.primary_feature_id,
            "role_name": shape.role_name,
            "grooves": shape
                .grooves
                .iter()
                .map(|groove| {
                    let mut value = json!({
                        "feature_id": groove.feature_id,
                        "center": groove.center,
                        "axis": groove.axis.as_str(),
                        "path_radius": groove.path_radius,
                        "lead": groove.lead,
                        "height": groove.height,
                        "handedness": groove.handedness,
                        "start_angle": groove.start_angle,
                        "x_min": groove.x_min,
                        "x_max": groove.x_max,
                        "y_min": groove.y_min,
                        "y_max": groove.y_max,
                        "outer": groove.outer,
                    });
                    if let Some(profile) = &groove.profile {
                        value["profile"] = json!(profile);
                    }
                    value
                })
                .collect::<Vec<_>>(),
        }),
        Shape::Loft(shape) => json!({
            "kind": "loft",
            "base": shape.base,
            "axis": shape.axis,
            "feature_id": shape.feature_id,
            "sections": shape
                .sections
                .iter()
                .map(|section| json!({"t": section.t, "radius": section.radius}))
                .collect::<Vec<_>>(),
        }),
        Shape::ChamferedBox(shape) => json!({
            "kind": "chamfered_box",
            "base": shape_descriptor(&Shape::Box(shape.base.clone())),
            "extrude": extrude_json(&shape.extrude),
            "distance": shape.distance,
            "feature_id": shape.feature_id,
            "surface_face": shape.surface_face,
        }),
        Shape::ChamferedHoledBox(shape) => json!({
            "kind": "chamfered_holed_box",
            "base": shape_descriptor(&Shape::BoxWithHoles(shape.base.clone())),
            "distance": shape.distance,
            "feature_id": shape.feature_id,
            "at_max": shape.at_max,
        }),
        Shape::FilletedExtrude(shape) => json!({
            "kind": "filleted_extrude",
            "extrude": extrude_json(&shape.extrude),
            "finish_id": shape.finish_id,
            "radius": shape.radius,
            "surface_face": shape.surface_face,
        }),
        Shape::ProfiledBox(shape) => {
            let variant = match &shape.kind {
                ProfiledBoxKind::HolePattern {
                    feature_id,
                    radius,
                    centers,
                } => json!({
                    "variant": "hole_pattern",
                    "feature_id": feature_id,
                    "radius": radius,
                    "centers": centers,
                }),
                ProfiledBoxKind::MultiHole { holes } => json!({
                    "variant": "multi_hole",
                    "holes": holes
                        .iter()
                        .map(|hole| json!({
                            "feature_id": hole.feature_id,
                            "center": hole.center,
                            "radius": hole.radius,
                        }))
                        .collect::<Vec<_>>(),
                }),
                ProfiledBoxKind::Rounded {
                    finish_id,
                    radius,
                    hole_feature_id,
                    hole_radius,
                    hole_centers,
                } => {
                    let holes = hole_centers
                        .iter()
                        .map(|center| {
                            json!({
                                "center": center,
                                "radius": hole_radius.unwrap_or(0.0),
                            })
                        })
                        .collect::<Vec<_>>();
                    json!({
                        "variant": "rounded",
                        "finish_id": finish_id,
                        "radius": radius,
                        "hole_feature_id": hole_feature_id,
                        "holes": holes,
                    })
                }
                ProfiledBoxKind::BoxCut {
                    cut_feature_id,
                    hole_feature_id,
                    hole_radius,
                    hole_center,
                    cut_min,
                    cut_max,
                    axis,
                } => json!({
                    "variant": "box_cut",
                    "cut_feature_id": cut_feature_id,
                    "hole_feature_id": hole_feature_id,
                    "hole_radius": hole_radius,
                    "hole_center": hole_center,
                    "cut_min": cut_min,
                    "cut_max": cut_max,
                    "axis": axis.as_str(),
                }),
            };
            json!({
                "kind": "profiled_box",
                "base": shape_descriptor(&Shape::Box(shape.base.clone())),
                "variant": variant,
            })
        }
        Shape::ShellBox(shape) => json!({
            "kind": "shell_box",
            "base": shape_descriptor(&Shape::Box(shape.base.clone())),
            "thickness": shape.thickness,
            "feature_id": shape.feature_id,
            "opening_top": shape.opening_top,
            "opening_bottom": shape.opening_bottom,
            "corner_chamfers": shape.corner_chamfers,
            "chamfer_id": shape.chamfer_id,
        }),
        Shape::ShellPrism(shape) => json!({
            "kind": "unsupported",
            "shape": "shell_prism",
            "feature_id": shape.feature_id,
            "shell_id": shape.shell_id,
        }),
        Shape::BooleanBox(shape) => json!({
            "kind": "boolean_box",
            "solids": shape
                .solids
                .iter()
                .map(|solid| {
                    solid
                        .iter()
                        .map(|cell| json!({"min": cell.min, "max": cell.max}))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>(),
            "faces": shape
                .faces
                .iter()
                .map(|face| json!({
                    "axis": face.axis,
                    "positive": face.positive,
                    "plane": face.plane,
                    "min": face.min,
                    "max": face.max,
                    "rects": face
                        .rects
                        .iter()
                        .map(|rect| json!({"min": rect.min, "max": rect.max}))
                        .collect::<Vec<_>>(),
                    "source": face.source,
                }))
                .collect::<Vec<_>>(),
            "edges": shape
                .edges
                .iter()
                .map(|(start, end)| json!({"start": start, "end": end}))
                .collect::<Vec<_>>(),
            "operands": shape
                .operands
                .iter()
                .map(|operand| json!({
                    "feature_id": operand.feature_id,
                    "operation": operand.operation,
                    "min": operand.min,
                    "max": operand.max,
                }))
                .collect::<Vec<_>>(),
            "roles": shape
                .roles
                .iter()
                .map(|(key, face)| json!([key, face]))
                .collect::<Vec<_>>(),
            "shell_count": shape.shell_count,
        }),
        Shape::Compound(shape) => json!({
            "kind": "compound",
            "shapes": shape.shapes.iter().map(shape_descriptor).collect::<Vec<_>>(),
            "cuts": shape.cuts.iter().map(shape_descriptor).collect::<Vec<_>>(),
        }),
        Shape::Transformed(shape) => json!({
            "kind": "transformed",
            "inner": shape_descriptor(&shape.inner),
            "rotation": shape.rotation.0,
            "translation": shape.translation,
        }),
        Shape::Rotor(shape) => json!({
            "kind": "rotor",
            "extrude": extrude_json(&shape.extrude),
            "hub": shape_descriptor(&Shape::Cylinder(shape.hub.clone())),
            "bore": shape.bore.as_ref().map(hole_json),
            "blade_count": shape.blade_count,
            "blade_inner": shape.blade_inner,
            "blade_outer": shape.blade_outer,
            "blade_width": shape.blade_width,
            "blade_feature_id": shape.blade_feature_id,
            "pattern_feature_id": shape.pattern_feature_id,
        }),
        Shape::CircularBlades(shape) => json!({
            "kind": "circular_blades",
            "seed": shape_descriptor(&Shape::Extrude(shape.seed.clone())),
            "count": shape.count,
            "blade": {
                "inner": shape.blade.inner,
                "outer": shape.blade.outer,
                "width": shape.blade.width,
            },
            "pattern_feature_id": shape.pattern_feature_id,
        }),
        Shape::Imported(shape) => shape.descriptor_json(),
        // General B-rep has no custom round-trip descriptor: the STEP writer
        // omits the metadata comment for any file containing one, so re-import
        // goes through the external-STEP topology decoder.
        Shape::Brep(shape) => json!({
            "kind": "brep",
            "feature_id": shape.feature_id,
            "fingerprint": shape.fingerprint(),
        }),
        Shape::Filleted(shape) => json!({
            "kind": "filleted",
            "fingerprint": shape.fingerprint(),
            "feature_id": shape.feature_id(),
        }),
        Shape::BoxSphereIntersection(shape) => json!({
            "kind": "box_sphere_intersection",
            "center": shape.center,
            "half_extent": shape.half_extent,
            "radius": shape.radius,
            "box_feature_id": shape.box_feature_id,
            "sphere_feature_id": shape.sphere_feature_id,
            "feature_id": shape.feature_id,
        }),
        Shape::CylinderIntersection(shape) => json!({
            "kind": "perpendicular_cylinders_intersection",
            "center": shape.center,
            "axis_u": shape.axis_u,
            "axis_v": shape.axis_v,
            "axis_w": shape.axis_w,
            "radius_u": shape.radius_u,
            "radius_v": shape.radius_v,
            "first_feature_id": shape.first_feature_id,
            "second_feature_id": shape.second_feature_id,
            "feature_id": shape.feature_id,
        }),
    }
}

// ---------------------------------------------------------------------------
// Shape decode
// ---------------------------------------------------------------------------

fn box_from_json(value: &Value) -> Result<BoxShape, String> {
    Ok(BoxShape {
        min: arr3(
            value
                .get("min")
                .ok_or_else(|| invalid_metadata("box missing min"))?,
            "box.min",
        )?,
        max: arr3(
            value
                .get("max")
                .ok_or_else(|| invalid_metadata("box missing max"))?,
            "box.max",
        )?,
        feature_id: str_field(value, "feature_id")?.to_owned(),
    })
}

fn hole_from_json(value: &Value) -> Result<HoleSpec, String> {
    Ok(HoleSpec {
        feature_id: str_field(value, "feature_id")?.to_owned(),
        at: arr3(
            value
                .get("at")
                .ok_or_else(|| invalid_metadata("hole missing at"))?,
            "hole.at",
        )?,
        radius: num(
            value
                .get("radius")
                .ok_or_else(|| invalid_metadata("hole missing radius"))?,
            "hole.radius",
        )?,
        axis: axis_field(
            value
                .get("axis")
                .ok_or_else(|| invalid_metadata("hole missing axis"))?,
            "hole.axis",
        )?,
        through: value
            .get("through")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid_metadata("hole missing through"))?,
        depth: match value.get("depth") {
            None | Some(Value::Null) => None,
            Some(depth) => Some(num(depth, "hole.depth")?),
        },
    })
}

fn loop_from_json(value: &Value) -> Result<ProfileLoop, String> {
    let segments = value
        .get("segments")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_metadata("profile loop missing segments"))?;
    let mut out = Vec::with_capacity(segments.len());
    for segment in segments {
        let kind = str_field(segment, "kind")?;
        out.push(match kind {
            "line" => ProfileSegment::Line {
                start: arr2(
                    segment
                        .get("start")
                        .ok_or_else(|| invalid_metadata("line missing start"))?,
                    "line.start",
                )?,
                end: arr2(
                    segment
                        .get("end")
                        .ok_or_else(|| invalid_metadata("line missing end"))?,
                    "line.end",
                )?,
            },
            "arc" => ProfileSegment::Arc {
                center: arr2(
                    segment
                        .get("center")
                        .ok_or_else(|| invalid_metadata("arc missing center"))?,
                    "arc.center",
                )?,
                radius: num(
                    segment
                        .get("radius")
                        .ok_or_else(|| invalid_metadata("arc missing radius"))?,
                    "arc.radius",
                )?,
                start_angle: num(
                    segment
                        .get("start_angle")
                        .ok_or_else(|| invalid_metadata("arc missing start_angle"))?,
                    "arc.start_angle",
                )?,
                sweep: num(
                    segment
                        .get("sweep")
                        .ok_or_else(|| invalid_metadata("arc missing sweep"))?,
                    "arc.sweep",
                )?,
                start: arr2(
                    segment
                        .get("start")
                        .ok_or_else(|| invalid_metadata("arc missing start"))?,
                    "arc.start",
                )?,
                end: arr2(
                    segment
                        .get("end")
                        .ok_or_else(|| invalid_metadata("arc missing end"))?,
                    "arc.end",
                )?,
            },
            other => return Err(invalid_metadata(format!("unknown profile segment `{other}`"))),
        });
    }
    Ok(ProfileLoop { segments: out })
}

fn profile_from_json(value: &Value) -> Result<Profile, String> {
    let outer = loop_from_json(
        value
            .get("outer")
            .ok_or_else(|| invalid_metadata("profile missing outer loop"))?,
    )?;
    let mut holes = Vec::new();
    if let Some(items) = value.get("holes").and_then(Value::as_array) {
        for hole in items {
            holes.push(loop_from_json(hole)?);
        }
    }
    Ok(Profile { outer, holes })
}

fn extrude_from_json(value: &Value) -> Result<ExtrudeShape, String> {
    Ok(ExtrudeShape {
        profile: profile_from_json(
            value
                .get("profile")
                .ok_or_else(|| invalid_metadata("extrude missing profile"))?,
        )?,
        at: arr3(
            value
                .get("at")
                .ok_or_else(|| invalid_metadata("extrude missing at"))?,
            "extrude.at",
        )?,
        axis: axis_field(
            value
                .get("axis")
                .ok_or_else(|| invalid_metadata("extrude missing axis"))?,
            "extrude.axis",
        )?,
        height: num(
            value
                .get("height")
                .ok_or_else(|| invalid_metadata("extrude missing height"))?,
            "extrude.height",
        )?,
        start_offset: match value.get("start_offset") {
            None | Some(Value::Null) => 0.0,
            Some(offset) => num(offset, "extrude.start_offset")?,
        },
        feature_id: str_field(value, "feature_id")?.to_owned(),
    })
}

fn profile_box_cut(
    base: BoxShape,
    axis: Axis,
    hole_feature_id: String,
    hole_radius: f64,
    hole_center: [f64; 2],
    cut_min: [f64; 2],
    cut_max: [f64; 2],
    cut_feature_id: &str,
) -> Result<ProfiledBoxShape, WorkerError> {
    let (hole_at, tool_min, tool_max) = match axis {
        Axis::X => {
            let hole_at = [
                0.0,
                base.min[1] + hole_center[1],
                base.max[2] - hole_center[0],
            ];
            let tool_min = [
                base.min[0],
                base.min[1] + cut_min[1],
                base.max[2] - cut_max[0],
            ];
            let tool_max = [
                base.max[0],
                base.min[1] + cut_max[1],
                base.max[2] - cut_min[0],
            ];
            (hole_at, tool_min, tool_max)
        }
        Axis::Y => {
            let hole_at = [
                base.min[0] + hole_center[0],
                0.0,
                base.max[2] - hole_center[1],
            ];
            let tool_min = [
                base.min[0] + cut_min[0],
                base.min[1],
                base.max[2] - cut_max[1],
            ];
            let tool_max = [
                base.min[0] + cut_max[0],
                base.max[1],
                base.max[2] - cut_min[1],
            ];
            (hole_at, tool_min, tool_max)
        }
        Axis::Z => {
            let hole_at = [base.min[0] + hole_center[0], base.min[1] + hole_center[1], 0.0];
            let tool_min = [base.min[0] + cut_min[0], base.min[1] + cut_min[1], base.min[2]];
            let tool_max = [base.min[0] + cut_max[0], base.min[1] + cut_max[1], base.max[2]];
            (hole_at, tool_min, tool_max)
        }
        other => {
            return Err(WorkerError::simple(format!(
                "unsupported box cut axis {}",
                other.as_str()
            )));
        }
    };
    let hole = HoleSpec {
        feature_id: hole_feature_id,
        at: hole_at,
        radius: hole_radius,
        axis,
        through: true,
        depth: None,
    };
    let tool = BoxShape {
        min: tool_min,
        max: tool_max,
        feature_id: cut_feature_id.to_owned(),
    };
    ProfiledBoxShape::box_cut(&base, &hole, &tool, cut_feature_id)
}

fn shape_from_json(value: &Value) -> Result<Shape, String> {
    let kind = str_field(value, "kind")?;
    match kind {
        "box" => box_from_json(value).map(Shape::Box),
        "box_with_holes" => {
            let base = box_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("box_with_holes missing base"))?,
            )?;
            let hole = hole_from_json(
                value
                    .get("hole")
                    .ok_or_else(|| invalid_metadata("box_with_holes missing hole"))?,
            )?;
            Ok(Shape::BoxWithHoles(HoledBoxShape { base, hole }))
        }
        "cylinder" => Ok(Shape::Cylinder(CylinderShape {
            base: arr3(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("cylinder missing base"))?,
                "cylinder.base",
            )?,
            radius: num(
                value
                    .get("radius")
                    .ok_or_else(|| invalid_metadata("cylinder missing radius"))?,
                "cylinder.radius",
            )?,
            height: num(
                value
                    .get("height")
                    .ok_or_else(|| invalid_metadata("cylinder missing height"))?,
                "cylinder.height",
            )?,
            axis: axis_field(
                value
                    .get("axis")
                    .ok_or_else(|| invalid_metadata("cylinder missing axis"))?,
                "cylinder.axis",
            )?,
            feature_id: str_field(value, "feature_id")?.to_owned(),
        })),
        "cylinder_with_hole" => {
            let cylinder = shape_from_json(
                value
                    .get("cylinder")
                    .ok_or_else(|| invalid_metadata("cylinder_with_hole missing cylinder"))?,
            )
            .and_then(|shape| match shape {
                Shape::Cylinder(cylinder) => Ok(cylinder),
                _ => Err(invalid_metadata("cylinder_with_hole inner is not a cylinder")),
            })?;
            let hole = hole_from_json(
                value
                    .get("hole")
                    .ok_or_else(|| invalid_metadata("cylinder_with_hole missing hole"))?,
            )?;
            Ok(Shape::CylinderWithHole(CylinderWithHoleShape::new(
                cylinder, hole,
            )))
        }
        "sphere" => Ok(Shape::Sphere(SphereShape {
            center: arr3(
                value
                    .get("center")
                    .ok_or_else(|| invalid_metadata("sphere missing center"))?,
                "sphere.center",
            )?,
            radius: num(
                value
                    .get("radius")
                    .ok_or_else(|| invalid_metadata("sphere missing radius"))?,
                "sphere.radius",
            )?,
            feature_id: str_field(value, "feature_id")?.to_owned(),
        })),
        "cone" => Ok(Shape::Cone(ConeShape {
            base: arr3(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("cone missing base"))?,
                "cone.base",
            )?,
            bottom_radius: num(
                value
                    .get("bottom_radius")
                    .ok_or_else(|| invalid_metadata("cone missing bottom_radius"))?,
                "cone.bottom_radius",
            )?,
            top_radius: num(
                value
                    .get("top_radius")
                    .ok_or_else(|| invalid_metadata("cone missing top_radius"))?,
                "cone.top_radius",
            )?,
            height: num(
                value
                    .get("height")
                    .ok_or_else(|| invalid_metadata("cone missing height"))?,
                "cone.height",
            )?,
            axis: axis_field(
                value
                    .get("axis")
                    .ok_or_else(|| invalid_metadata("cone missing axis"))?,
                "cone.axis",
            )?,
            feature_id: str_field(value, "feature_id")?.to_owned(),
        })),
        "extrude" => Ok(Shape::Extrude(extrude_from_json(
            value
                .get("extrude")
                .ok_or_else(|| invalid_metadata("extrude missing payload"))?,
        )?)),
        "imported_step" => ImportedShape::from_descriptor(value)
            .map(Shape::Imported)
            .map_err(|message| invalid_metadata(message)),
        "revolve" => {
            let profile = profile_from_json(
                value
                    .get("profile")
                    .ok_or_else(|| invalid_metadata("revolve missing profile"))?,
            )?;
            let at = arr3(
                value
                    .get("at")
                    .ok_or_else(|| invalid_metadata("revolve missing at"))?,
                "revolve.at",
            )?;
            let axis = axis_field(
                value
                    .get("axis")
                    .ok_or_else(|| invalid_metadata("revolve missing axis"))?,
                "revolve.axis",
            )?;
            let feature_id = str_field(value, "feature_id")?;
            RevolveShape::new(profile, at, axis, feature_id)
                .map(Shape::Revolve)
                .map_err(|error| error.message)
        }
        "sweep" => {
            let pieces_value = value
                .get("pieces")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("sweep missing pieces"))?;
            let mut pieces = Vec::with_capacity(pieces_value.len());
            for piece in pieces_value {
                match str_field(piece, "kind")? {
                    "cylinder" => pieces.push(SweepPiece::Cylinder(SweepCylinder {
                        base: arr3(
                            piece
                                .get("base")
                                .ok_or_else(|| invalid_metadata("sweep cylinder missing base"))?,
                            "sweep.base",
                        )?,
                        direction: arr3(
                            piece.get("direction").ok_or_else(|| {
                                invalid_metadata("sweep cylinder missing direction")
                            })?,
                            "sweep.direction",
                        )?,
                        radius: num(
                            piece
                                .get("radius")
                                .ok_or_else(|| invalid_metadata("sweep cylinder missing radius"))?,
                            "sweep.radius",
                        )?,
                        height: num(
                            piece
                                .get("height")
                                .ok_or_else(|| invalid_metadata("sweep cylinder missing height"))?,
                            "sweep.height",
                        )?,
                    })),
                    "arc" => pieces.push(SweepPiece::Arc(TorusArc {
                        center: arr3(
                            piece
                                .get("center")
                                .ok_or_else(|| invalid_metadata("sweep arc missing center"))?,
                            "sweep.center",
                        )?,
                        axis: axis_field(
                            piece
                                .get("axis")
                                .ok_or_else(|| invalid_metadata("sweep arc missing axis"))?,
                            "sweep.axis",
                        )?,
                        radius: num(
                            piece
                                .get("radius")
                                .ok_or_else(|| invalid_metadata("sweep arc missing radius"))?,
                            "sweep.radius",
                        )?,
                        profile_radius: num(
                            piece.get("profile_radius").ok_or_else(|| {
                                invalid_metadata("sweep arc missing profile_radius")
                            })?,
                            "sweep.profile_radius",
                        )?,
                        start_angle: num(
                            piece
                                .get("start_angle")
                                .ok_or_else(|| invalid_metadata("sweep arc missing start_angle"))?,
                            "sweep.start_angle",
                        )?,
                        sweep_angle: num(
                            piece
                                .get("sweep_angle")
                                .ok_or_else(|| invalid_metadata("sweep arc missing sweep_angle"))?,
                            "sweep.sweep_angle",
                        )?,
                    })),
                    other => return Err(invalid_metadata(format!("unknown sweep piece `{other}`"))),
                }
            }
            Ok(Shape::Sweep(SweepShape::from_pieces(
                pieces,
                str_field(value, "feature_id")?,
            )))
        }
        "threaded_cylinder" => {
            let cylinder = match shape_from_json(
                value
                    .get("cylinder")
                    .ok_or_else(|| invalid_metadata("threaded_cylinder missing cylinder"))?,
            )? {
                Shape::Cylinder(cylinder) => cylinder,
                _ => {
                    return Err(invalid_metadata(
                        "threaded_cylinder cylinder is not a cylinder",
                    ));
                }
            };
            let bore = match value.get("bore") {
                None | Some(Value::Null) => None,
                Some(value) => Some(num(value, "threaded_cylinder.bore")?),
            };
            let grooves_value = value
                .get("grooves")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("threaded_cylinder missing grooves"))?;
            let mut grooves = Vec::with_capacity(grooves_value.len());
            for groove in grooves_value {
                grooves.push(HelixGroove {
                    feature_id: str_field(groove, "feature_id")?.to_owned(),
                    center: arr3(
                        groove
                            .get("center")
                            .ok_or_else(|| invalid_metadata("groove missing center"))?,
                        "groove.center",
                    )?,
                    axis: axis_field(
                        groove
                            .get("axis")
                            .ok_or_else(|| invalid_metadata("groove missing axis"))?,
                        "groove.axis",
                    )?,
                    path_radius: num(
                        groove
                            .get("path_radius")
                            .ok_or_else(|| invalid_metadata("groove missing path_radius"))?,
                        "groove.path_radius",
                    )?,
                    lead: num(
                        groove
                            .get("lead")
                            .ok_or_else(|| invalid_metadata("groove missing lead"))?,
                        "groove.lead",
                    )?,
                    height: num(
                        groove
                            .get("height")
                            .ok_or_else(|| invalid_metadata("groove missing height"))?,
                        "groove.height",
                    )?,
                    handedness: num(
                        groove
                            .get("handedness")
                            .ok_or_else(|| invalid_metadata("groove missing handedness"))?,
                        "groove.handedness",
                    )?,
                    start_angle: num(
                        groove
                            .get("start_angle")
                            .ok_or_else(|| invalid_metadata("groove missing start_angle"))?,
                        "groove.start_angle",
                    )?,
                    x_min: num(
                        groove
                            .get("x_min")
                            .ok_or_else(|| invalid_metadata("groove missing x_min"))?,
                        "groove.x_min",
                    )?,
                    x_max: num(
                        groove
                            .get("x_max")
                            .ok_or_else(|| invalid_metadata("groove missing x_max"))?,
                        "groove.x_max",
                    )?,
                    y_min: num(
                        groove
                            .get("y_min")
                            .ok_or_else(|| invalid_metadata("groove missing y_min"))?,
                        "groove.y_min",
                    )?,
                    y_max: num(
                        groove
                            .get("y_max")
                            .ok_or_else(|| invalid_metadata("groove missing y_max"))?,
                        "groove.y_max",
                    )?,
                    outer: groove
                        .get("outer")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| invalid_metadata("groove missing outer"))?,
                    profile: match groove.get("profile") {
                        None | Some(Value::Null) => None,
                        Some(Value::Array(points)) => {
                            let mut polygon = Vec::with_capacity(points.len());
                            for point in points {
                                let pair = point
                                    .as_array()
                                    .filter(|pair| pair.len() == 2)
                                    .and_then(|pair| Some([pair[0].as_f64()?, pair[1].as_f64()?]))
                                    .ok_or_else(|| {
                                        invalid_metadata("groove profile point is not [x, y]")
                                    })?;
                                polygon.push(pair);
                            }
                            Some(polygon)
                        }
                        Some(_) => {
                            return Err(invalid_metadata("groove profile must be an array"));
                        }
                    },
                });
            }
            let primary_feature_id = str_field(value, "primary_feature_id")?;
            let role_name = str_field(value, "role_name")?;
            let additive = value
                .get("additive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let shape = if additive {
                ThreadedCylinderShape::new_additive(
                    cylinder,
                    bore,
                    grooves,
                    primary_feature_id,
                    role_name,
                )
            } else {
                ThreadedCylinderShape::new(
                    cylinder,
                    bore,
                    grooves,
                    primary_feature_id,
                    role_name,
                )
            };
            shape
                .map(Shape::ThreadedCylinder)
                .map_err(|error| error.message)
        }
        "loft" => {
            let sections_value = value
                .get("sections")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("loft missing sections"))?;
            let mut sections = Vec::with_capacity(sections_value.len());
            for section in sections_value {
                sections.push(LoftSection {
                    t: num(
                        section
                            .get("t")
                            .ok_or_else(|| invalid_metadata("loft section missing t"))?,
                        "loft.section.t",
                    )?,
                    radius: num(
                        section
                            .get("radius")
                            .ok_or_else(|| invalid_metadata("loft section missing radius"))?,
                        "loft.section.radius",
                    )?,
                });
            }
            Ok(Shape::Loft(LoftShape {
                base: arr3(
                    value
                        .get("base")
                        .ok_or_else(|| invalid_metadata("loft missing base"))?,
                    "loft.base",
                )?,
                axis: arr3(
                    value
                        .get("axis")
                        .ok_or_else(|| invalid_metadata("loft missing axis"))?,
                    "loft.axis",
                )?,
                sections,
                feature_id: str_field(value, "feature_id")?.to_owned(),
                general: None,
            }))
        }
        "chamfered_box" => Ok(Shape::ChamferedBox(ChamferedBoxShape {
            base: box_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("chamfered_box missing base"))?,
            )?,
            extrude: extrude_from_json(
                value
                    .get("extrude")
                    .ok_or_else(|| invalid_metadata("chamfered_box missing extrude"))?,
            )?,
            distance: num(
                value
                    .get("distance")
                    .ok_or_else(|| invalid_metadata("chamfered_box missing distance"))?,
                "chamfered_box.distance",
            )?,
            feature_id: str_field(value, "feature_id")?.to_owned(),
            surface_face: value
                .get("surface_face")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid_metadata("chamfered_box missing surface_face"))?
                as usize,
        })),
        "chamfered_holed_box" => {
            let base = match shape_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("chamfered_holed_box missing base"))?,
            )? {
                Shape::BoxWithHoles(base) => base,
                _ => return Err(invalid_metadata("chamfered_holed_box base is not a holed box")),
            };
            let distance = num(
                value
                    .get("distance")
                    .ok_or_else(|| invalid_metadata("chamfered_holed_box missing distance"))?,
                "chamfered_holed_box.distance",
            )?;
            let feature_id = str_field(value, "feature_id")?;
            let at_max = value
                .get("at_max")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid_metadata("chamfered_holed_box missing at_max"))?;
            ChamferedHoledBoxShape::new(&base, distance, feature_id, at_max)
                .map(Shape::ChamferedHoledBox)
                .map_err(|error| error.message)
        }
        "filleted_extrude" => Ok(Shape::FilletedExtrude(FilletedExtrudeShape {
            extrude: extrude_from_json(
                value
                    .get("extrude")
                    .ok_or_else(|| invalid_metadata("filleted_extrude missing extrude"))?,
            )?,
            finish_id: str_field(value, "finish_id")?.to_owned(),
            radius: num(
                value
                    .get("radius")
                    .ok_or_else(|| invalid_metadata("filleted_extrude missing radius"))?,
                "filleted_extrude.radius",
            )?,
            surface_face: value
                .get("surface_face")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid_metadata("filleted_extrude missing surface_face"))?
                as usize,
        })),
        "profiled_box" => {
            let base = box_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("profiled_box missing base"))?,
            )?;
            let variant = value
                .get("variant")
                .ok_or_else(|| invalid_metadata("profiled_box missing variant"))?;
            let variant_kind = str_field(variant, "variant")?;
            let shape = match variant_kind {
                "hole_pattern" => {
                    let radius = num(
                        variant
                            .get("radius")
                            .ok_or_else(|| invalid_metadata("hole_pattern missing radius"))?,
                        "hole_pattern.radius",
                    )?;
                    let centers = variant
                        .get("centers")
                        .and_then(Value::as_array)
                        .ok_or_else(|| invalid_metadata("hole_pattern missing centers"))?
                        .iter()
                        .map(|center| arr2(center, "hole_pattern.centers"))
                        .collect::<Result<Vec<_>, _>>()?;
                    ProfiledBoxShape::hole_pattern(
                        &base,
                        radius,
                        centers,
                        str_field(variant, "feature_id")?,
                    )
                }
                "multi_hole" => {
                    let holes = variant
                        .get("holes")
                        .and_then(Value::as_array)
                        .ok_or_else(|| invalid_metadata("multi_hole missing holes"))?
                        .iter()
                        .map(|hole| {
                            Ok(ProfiledHole {
                                feature_id: str_field(hole, "feature_id")?.to_owned(),
                                center: arr2(
                                    hole
                                        .get("center")
                                        .ok_or_else(|| invalid_metadata("multi_hole hole missing center"))?,
                                    "multi_hole.center",
                                )?,
                                radius: num(
                                    hole
                                        .get("radius")
                                        .ok_or_else(|| invalid_metadata("multi_hole hole missing radius"))?,
                                    "multi_hole.radius",
                                )?,
                            })
                        })
                        .collect::<Result<Vec<_>, String>>()?;
                    ProfiledBoxShape::multi_hole(&base, holes)
                }
                "rounded" => {
                    let radius = num(
                        variant
                            .get("radius")
                            .ok_or_else(|| invalid_metadata("rounded box missing radius"))?,
                        "rounded.radius",
                    )?;
                    let holes = variant
                        .get("holes")
                        .and_then(Value::as_array)
                        .ok_or_else(|| invalid_metadata("rounded box missing holes"))?
                        .iter()
                        .map(|hole| {
                            Ok((
                                arr2(
                                    hole
                                        .get("center")
                                        .ok_or_else(|| invalid_metadata("rounded hole missing center"))?,
                                    "rounded.hole.center",
                                )?,
                                num(
                                    hole
                                        .get("radius")
                                        .ok_or_else(|| invalid_metadata("rounded hole missing radius"))?,
                                    "rounded.hole.radius",
                                )?,
                            ))
                        })
                        .collect::<Result<Vec<_>, String>>()?;
                    let hole_feature_id = str_field_opt(variant, "hole_feature_id")?;
                    ProfiledBoxShape::rounded(
                        &base,
                        holes,
                        hole_feature_id,
                        radius,
                        str_field(variant, "finish_id")?,
                        "fillet",
                    )
                }
                "box_cut" => {
                    let axis = axis_field(
                        variant
                            .get("axis")
                            .ok_or_else(|| invalid_metadata("box_cut missing axis"))?,
                        "box_cut.axis",
                    )?;
                    Ok(profile_box_cut(
                        base,
                        axis,
                        str_field(variant, "hole_feature_id")?.to_owned(),
                        num(
                            variant
                                .get("hole_radius")
                                .ok_or_else(|| invalid_metadata("box_cut missing hole_radius"))?,
                            "box_cut.hole_radius",
                        )?,
                        arr2(
                            variant
                                .get("hole_center")
                                .ok_or_else(|| invalid_metadata("box_cut missing hole_center"))?,
                            "box_cut.hole_center",
                        )?,
                        arr2(
                            variant
                                .get("cut_min")
                                .ok_or_else(|| invalid_metadata("box_cut missing cut_min"))?,
                            "box_cut.cut_min",
                        )?,
                        arr2(
                            variant
                                .get("cut_max")
                                .ok_or_else(|| invalid_metadata("box_cut missing cut_max"))?,
                            "box_cut.cut_max",
                        )?,
                        str_field(variant, "cut_feature_id")?,
                    )
                    .map_err(|error| error.message)?)
                }
                other => {
                    return Err(invalid_metadata(format!(
                        "unknown profiled box variant `{other}`"
                    )));
                }
            }
            .map_err(|error| error.message)?;
            Ok(Shape::ProfiledBox(shape))
        }
        "shell_box" => {
            let base = box_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("shell_box missing base"))?,
            )?;
            let thickness = num(
                value
                    .get("thickness")
                    .ok_or_else(|| invalid_metadata("shell_box missing thickness"))?,
                "shell_box.thickness",
            )?;
            let feature_id = str_field(value, "feature_id")?;
            let opening_top = value
                .get("opening_top")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid_metadata("shell_box missing opening_top"))?;
            let opening_bottom = value
                .get("opening_bottom")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid_metadata("shell_box missing opening_bottom"))?;
            let selector = match (opening_top, opening_bottom) {
                (true, false) => "top",
                (false, true) => "bottom",
                (true, true) => "both",
                (false, false) => "all",
            };
            let mut shell = ShellBoxShape::new(&base, thickness, selector, feature_id)
                .map_err(|error| error.message)?;
            if let Some(chamfers_value) = value.get("corner_chamfers") {
                let chamfers_array = chamfers_value
                    .as_array()
                    .filter(|items| items.len() == 4)
                    .ok_or_else(|| invalid_metadata("shell_box corner_chamfers must have 4 values"))?;
                let mut chamfers = [0.0f64; 4];
                for (index, item) in chamfers_array.iter().enumerate() {
                    chamfers[index] = num(item, "shell_box.corner_chamfers")?;
                }
                if chamfers.iter().any(|value| *value > 0.0) {
                    let chamfer_id = str_field_opt(value, "chamfer_id")?
                        .unwrap_or(feature_id);
                    shell = shell
                        .with_outer_vertical_chamfer(chamfers, chamfer_id)
                        .map_err(|error| error.message)?;
                }
            }
            Ok(Shape::ShellBox(shell))
        }
        "feature_box" => {
            let base = box_from_json(
                value
                    .get("base")
                    .ok_or_else(|| invalid_metadata("feature_box missing base"))?,
            )?;
            let feature_kind = value
                .get("feature_kind")
                .ok_or_else(|| invalid_metadata("feature_box missing feature_kind"))?;
            let kind = match str_field(feature_kind, "kind")? {
                "counterbore" => FeatureBoxKind::Counterbore {
                    radius: num(
                        feature_kind
                            .get("radius")
                            .ok_or_else(|| invalid_metadata("counterbore missing radius"))?,
                        "counterbore.radius",
                    )?,
                    depth: num(
                        feature_kind
                            .get("depth")
                            .ok_or_else(|| invalid_metadata("counterbore missing depth"))?,
                        "counterbore.depth",
                    )?,
                },
                "countersink" => FeatureBoxKind::Countersink {
                    radius: num(
                        feature_kind
                            .get("radius")
                            .ok_or_else(|| invalid_metadata("countersink missing radius"))?,
                        "countersink.radius",
                    )?,
                    angle_degrees: num(
                        feature_kind
                            .get("angle_degrees")
                            .ok_or_else(|| invalid_metadata("countersink missing angle_degrees"))?,
                        "countersink.angle_degrees",
                    )?,
                    depth: num(
                        feature_kind
                            .get("depth")
                            .ok_or_else(|| invalid_metadata("countersink missing depth"))?,
                        "countersink.depth",
                    )?,
                },
                "pocket" => FeatureBoxKind::Pocket {
                    size: arr2(
                        feature_kind
                            .get("size")
                            .ok_or_else(|| invalid_metadata("pocket missing size"))?,
                        "pocket.size",
                    )?,
                    at: arr2(
                        feature_kind
                            .get("at")
                            .ok_or_else(|| invalid_metadata("pocket missing at"))?,
                        "pocket.at",
                    )?,
                    depth: num(
                        feature_kind
                            .get("depth")
                            .ok_or_else(|| invalid_metadata("pocket missing depth"))?,
                        "pocket.depth",
                    )?,
                },
                "offset" => FeatureBoxKind::Offset {
                    distance: num(
                        feature_kind
                            .get("distance")
                            .ok_or_else(|| invalid_metadata("offset missing distance"))?,
                        "offset.distance",
                    )?,
                },
                other => {
                    return Err(invalid_metadata(format!(
                        "unknown feature box kind `{other}`"
                    )));
                }
            };
            let hole = match value.get("hole") {
                None | Some(Value::Null) => None,
                Some(hole) => Some(hole_from_json(hole)?),
            };
            Ok(Shape::FeatureBox(FeatureBoxShape {
                base,
                feature_id: str_field(value, "feature_id")?.to_owned(),
                hole,
                kind,
            }))
        }
        "boolean_box" => {
            let solids_value = value
                .get("solids")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("boolean_box missing solids"))?;
            let mut solids = Vec::with_capacity(solids_value.len());
            for solid in solids_value {
                let cells = solid
                    .as_array()
                    .ok_or_else(|| invalid_metadata("boolean_box solid must be an array"))?;
                let mut out = Vec::with_capacity(cells.len());
                for cell in cells {
                    out.push(BooleanCell {
                        min: arr3(
                            cell.get("min")
                                .ok_or_else(|| invalid_metadata("boolean cell missing min"))?,
                            "boolean.cell.min",
                        )?,
                        max: arr3(
                            cell.get("max")
                                .ok_or_else(|| invalid_metadata("boolean cell missing max"))?,
                            "boolean.cell.max",
                        )?,
                    });
                }
                solids.push(out);
            }
            let faces_value = value
                .get("faces")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("boolean_box missing faces"))?;
            let mut faces = Vec::with_capacity(faces_value.len());
            for face in faces_value {
                let min = arr3(
                    face.get("min")
                        .ok_or_else(|| invalid_metadata("boolean face missing min"))?,
                    "boolean.face.min",
                )?;
                let max = arr3(
                    face.get("max")
                        .ok_or_else(|| invalid_metadata("boolean face missing max"))?,
                    "boolean.face.max",
                )?;
                let rects = match face.get("rects").and_then(Value::as_array) {
                    Some(items) => {
                        let mut rects = Vec::with_capacity(items.len());
                        for item in items {
                            rects.push(BooleanCell {
                                min: arr3(
                                    item.get("min")
                                        .ok_or_else(|| invalid_metadata("boolean rect missing min"))?,
                                    "boolean.rect.min",
                                )?,
                                max: arr3(
                                    item.get("max")
                                        .ok_or_else(|| invalid_metadata("boolean rect missing max"))?,
                                    "boolean.rect.max",
                                )?,
                            });
                        }
                        rects
                    }
                    None => vec![BooleanCell { min, max }],
                };
                faces.push(BooleanFace {
                    axis: face
                        .get("axis")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| invalid_metadata("boolean face missing axis"))?
                        as usize,
                    positive: face
                        .get("positive")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| invalid_metadata("boolean face missing positive"))?,
                    plane: num(
                        face
                            .get("plane")
                            .ok_or_else(|| invalid_metadata("boolean face missing plane"))?,
                        "boolean.face.plane",
                    )?,
                    min,
                    max,
                    rects,
                    source: face
                        .get("source")
                        .and_then(Value::as_u64)
                        .map(|value| value as usize),
                });
            }
            let edges_value = value
                .get("edges")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("boolean_box missing edges"))?;
            let mut edges = Vec::with_capacity(edges_value.len());
            for edge in edges_value {
                edges.push((
                    arr3(
                        edge.get("start")
                            .ok_or_else(|| invalid_metadata("boolean edge missing start"))?,
                        "boolean.edge.start",
                    )?,
                    arr3(
                        edge.get("end")
                            .ok_or_else(|| invalid_metadata("boolean edge missing end"))?,
                        "boolean.edge.end",
                    )?,
                ));
            }
            let operands_value = value
                .get("operands")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("boolean_box missing operands"))?;
            let mut operands = Vec::with_capacity(operands_value.len());
            for operand in operands_value {
                operands.push(BooleanOperand {
                    feature_id: str_field(operand, "feature_id")?.to_owned(),
                    operation: str_field(operand, "operation")?.to_owned(),
                    min: arr3(
                        operand
                            .get("min")
                            .ok_or_else(|| invalid_metadata("boolean operand missing min"))?,
                        "boolean.operand.min",
                    )?,
                    max: arr3(
                        operand
                            .get("max")
                            .ok_or_else(|| invalid_metadata("boolean operand missing max"))?,
                        "boolean.operand.max",
                    )?,
                });
            }
            let roles_value = value
                .get("roles")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("boolean_box missing roles"))?;
            let mut roles = Vec::with_capacity(roles_value.len());
            for role in roles_value {
                let items = role
                    .as_array()
                    .filter(|items| items.len() == 2)
                    .ok_or_else(|| invalid_metadata("boolean role must be [key, face]"))?;
                let key = items[0]
                    .as_str()
                    .ok_or_else(|| invalid_metadata("boolean role key must be a string"))?;
                let face = items[1]
                    .as_u64()
                    .ok_or_else(|| invalid_metadata("boolean role face must be an integer"))?
                    as usize;
                roles.push((key.to_owned(), face));
            }
            let shell_count = value
                .get("shell_count")
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .unwrap_or(solids.len());
            Ok(Shape::BooleanBox(BooleanBoxShape {
                solids,
                faces,
                edges,
                operands,
                roles,
                shell_count,
            }))
        }
        "compound" => {
            let items = value
                .get("shapes")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_metadata("compound missing shapes"))?;
            let mut shapes = Vec::with_capacity(items.len());
            for item in items {
                shapes.push(shape_from_json(item)?);
            }
            if shapes.is_empty() {
                return Err(invalid_metadata("compound has no shapes"));
            }
            let cuts = match value.get("cuts").and_then(Value::as_array) {
                Some(cuts_value) => {
                    let mut cuts = Vec::with_capacity(cuts_value.len());
                    for item in cuts_value {
                        cuts.push(shape_from_json(item)?);
                    }
                    cuts
                }
                None => Vec::new(),
            };
            Ok(Shape::Compound(CompoundShape::with_cuts(shapes, cuts)))
        }
        "transformed" => {
            let inner = shape_from_json(
                value
                    .get("inner")
                    .ok_or_else(|| invalid_metadata("transformed missing inner"))?,
            )?;
            let rotation = matrix3(
                value
                    .get("rotation")
                    .ok_or_else(|| invalid_metadata("transformed missing rotation"))?,
                "transformed.rotation",
            )?;
            let translation = arr3(
                value
                    .get("translation")
                    .ok_or_else(|| invalid_metadata("transformed missing translation"))?,
                "transformed.translation",
            )?;
            Ok(Shape::Transformed(Box::new(TransformedShape::wrap(
                inner,
                rotation,
                translation,
            ))))
        }
        "rotor" => {
            let extrude = extrude_from_json(
                value
                    .get("extrude")
                    .ok_or_else(|| invalid_metadata("rotor missing extrude"))?,
            )?;
            let hub = shape_from_json(
                value
                    .get("hub")
                    .ok_or_else(|| invalid_metadata("rotor missing hub"))?,
            )
            .and_then(|shape| match shape {
                Shape::Cylinder(cylinder) => Ok(cylinder),
                _ => Err(invalid_metadata("rotor hub is not a cylinder")),
            })?;
            let bore = match value.get("bore").filter(|entry| !entry.is_null()) {
                Some(entry) => Some(hole_from_json(entry)?),
                None => None,
            };
            let blade_count = value
                .get("blade_count")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid_metadata("rotor missing blade_count"))?
                as usize;
            let blade_inner = num(
                value
                    .get("blade_inner")
                    .ok_or_else(|| invalid_metadata("rotor missing blade_inner"))?,
                "rotor.blade_inner",
            )?;
            let blade_outer = num(
                value
                    .get("blade_outer")
                    .ok_or_else(|| invalid_metadata("rotor missing blade_outer"))?,
                "rotor.blade_outer",
            )?;
            let blade_width = num(
                value
                    .get("blade_width")
                    .ok_or_else(|| invalid_metadata("rotor missing blade_width"))?,
                "rotor.blade_width",
            )?;
            let blade_feature_id = str_field(value, "blade_feature_id")?.to_owned();
            let pattern_feature_id = str_field(value, "pattern_feature_id")?.to_owned();
            Ok(Shape::Rotor(RotorShape {
                extrude,
                hub,
                bore,
                blade_count,
                blade_inner,
                blade_outer,
                blade_width,
                blade_feature_id,
                pattern_feature_id,
            }))
        }
        "circular_blades" => {
            let seed = shape_from_json(
                value
                    .get("seed")
                    .ok_or_else(|| invalid_metadata("circular_blades missing seed"))?,
            )
            .and_then(|shape| match shape {
                Shape::Extrude(extrude) => Ok(extrude),
                _ => Err(invalid_metadata("circular_blades seed is not an extrusion")),
            })?;
            let count = value
                .get("count")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid_metadata("circular_blades missing count"))?
                as usize;
            let blade_value = value
                .get("blade")
                .ok_or_else(|| invalid_metadata("circular_blades missing blade"))?;
            let blade = crate::rotor::BladeRect {
                inner: num(
                    blade_value
                        .get("inner")
                        .ok_or_else(|| invalid_metadata("circular_blades blade missing inner"))?,
                    "circular_blades.blade.inner",
                )?,
                outer: num(
                    blade_value
                        .get("outer")
                        .ok_or_else(|| invalid_metadata("circular_blades blade missing outer"))?,
                    "circular_blades.blade.outer",
                )?,
                width: num(
                    blade_value
                        .get("width")
                        .ok_or_else(|| invalid_metadata("circular_blades blade missing width"))?,
                    "circular_blades.blade.width",
                )?,
            };
            let pattern_feature_id = str_field(value, "pattern_feature_id")?.to_owned();
            Ok(Shape::CircularBlades(CircularBladesShape {
                seed,
                count,
                blade,
                pattern_feature_id,
            }))
        }
        "box_sphere_intersection" => Ok(Shape::BoxSphereIntersection(
            crate::intersections::BoxSphereIntersectionShape {
                center: arr3(
                    value
                        .get("center")
                        .ok_or_else(|| invalid_metadata("box_sphere_intersection missing center"))?,
                    "box_sphere_intersection.center",
                )?,
                half_extent: num(
                    value
                        .get("half_extent")
                        .ok_or_else(|| {
                            invalid_metadata("box_sphere_intersection missing half_extent")
                        })?,
                    "box_sphere_intersection.half_extent",
                )?,
                radius: num(
                    value
                        .get("radius")
                        .ok_or_else(|| invalid_metadata("box_sphere_intersection missing radius"))?,
                    "box_sphere_intersection.radius",
                )?,
                box_feature_id: str_field(value, "box_feature_id")?.to_owned(),
                sphere_feature_id: str_field(value, "sphere_feature_id")?.to_owned(),
                feature_id: str_field(value, "feature_id")?.to_owned(),
            },
        )),
        "perpendicular_cylinders_intersection" => Ok(Shape::CylinderIntersection(
            crate::intersections::PerpendicularCylindersShape {
                center: arr3(
                    value
                        .get("center")
                        .ok_or_else(|| {
                            invalid_metadata("perpendicular_cylinders_intersection missing center")
                        })?,
                    "perpendicular_cylinders_intersection.center",
                )?,
                axis_u: value
                    .get("axis_u")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_metadata("perpendicular_cylinders_intersection missing axis_u"))?
                    as usize,
                axis_v: value
                    .get("axis_v")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_metadata("perpendicular_cylinders_intersection missing axis_v"))?
                    as usize,
                axis_w: value
                    .get("axis_w")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_metadata("perpendicular_cylinders_intersection missing axis_w"))?
                    as usize,
                radius_u: num(
                    value
                        .get("radius_u")
                        .ok_or_else(|| {
                            invalid_metadata("perpendicular_cylinders_intersection missing radius_u")
                        })?,
                    "perpendicular_cylinders_intersection.radius_u",
                )?,
                radius_v: num(
                    value
                        .get("radius_v")
                        .ok_or_else(|| {
                            invalid_metadata("perpendicular_cylinders_intersection missing radius_v")
                        })?,
                    "perpendicular_cylinders_intersection.radius_v",
                )?,
                first_feature_id: str_field(value, "first_feature_id")?.to_owned(),
                second_feature_id: str_field(value, "second_feature_id")?.to_owned(),
                feature_id: str_field(value, "feature_id")?.to_owned(),
            },
        )),
        "unsupported" => Err(invalid_metadata(format!(
            "STEP geometry kind `{}` is not supported by the candidate importer",
            value
                .get("shape")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ))),
        other => Err(invalid_metadata(format!(
            "unknown STEP geometry kind `{other}`"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Metadata import
// ---------------------------------------------------------------------------

fn extract_metadata(bytes: &[u8], asset: &str, feature_id: &str) -> Result<Value, WorkerError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        step_error(
            feature_id,
            format!("STEP asset `{asset}` is not UTF-8 Part 21 text"),
        )
    })?;
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if !trimmed.starts_with("ISO-10303-21;") || !text.contains("END-ISO-10303-21;") {
        return Err(step_error(
            feature_id,
            format!("STEP asset `{asset}` is not a valid ISO-10303-21 file"),
        ));
    }
    if !text.contains("DATA;") || !text.contains("ENDSEC;") {
        return Err(step_error(
            feature_id,
            format!("STEP asset `{asset}` has no DATA section"),
        ));
    }
    if !text.contains(METADATA_MARKER) {
        return external_step_metadata(bytes, asset, feature_id);
    }
    let start = text
        .find(METADATA_MARKER)
        .ok_or_else(|| {
            step_error(
                feature_id,
                format!("STEP asset `{asset}` has no Cadpad round-trip metadata"),
            )
        })?
        + METADATA_MARKER.len();
    let rest = &text[start..];
    let end = rest.find(METADATA_END).ok_or_else(|| {
        step_error(
            feature_id,
            format!("STEP asset `{asset}` has an unterminated metadata comment"),
        )
    })?;
    let value: Value = serde_json::from_str(&rest[..end]).map_err(|error| {
        step_error(
            feature_id,
            format!("STEP asset `{asset}` has invalid round-trip metadata: {error}"),
        )
    })?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(step_error(
            feature_id,
            format!("STEP asset `{asset}` uses an unsupported metadata version"),
        ));
    }
    Ok(value)
}

/// Decode a metadata-free external STEP asset through the pure-Rust STEP stack
/// and synthesize the same occurrence metadata the fast path consumes.
fn external_step_metadata(
    bytes: &[u8],
    asset: &str,
    feature_id: &str,
) -> Result<Value, WorkerError> {
    use cadpad_core::native::step_assembly::StepAssembly;
    use cadpad_core::native::step_topology::decode_topology;
    use cadpad_core::native::step_units::StepMetadata;

    let fail = |message: String| {
        step_error(
            feature_id,
            format!("STEP asset `{asset}` is not importable: {message}"),
        )
    };
    let file = cadpad_core::native::step::parse(bytes)
        .map_err(|error| fail(format!("Part 21 parse failed: {error}")))?;
    let metadata = StepMetadata::from_step_file(&file)
        .map_err(|error| fail(format!("units/schema error: {}", error.message)))?;
    let topology = decode_topology(&file, &metadata)
        .map_err(|error| fail(format!("topology error: {}", error.message)))?;
    let (topology, _report) = cadpad_core::native::step_heal::heal(&topology).map_err(|error| {
        WorkerError::new(
            error.code,
            format!("STEP asset `{asset}` is not importable: {}", error.message),
        )
        .feature(feature_id)
    })?;
    topology.validate().map_err(|error| {
        WorkerError::new(
            cadpad_core::native::step_topology::STEP_INVALID_SOLID,
            format!("STEP asset `{asset}` is not importable: {error}"),
        )
        .feature(feature_id)
    })?;
    let assembly = StepAssembly::from_step_file(&file)
        .map_err(|error| fail(format!("assembly error: {}", error.message)))?;
    let asset_sha256 = crate::geometry::sha256_hex(bytes);
    let mut occurrences = Vec::new();
    for occurrence in &assembly.occurrences {
        if occurrence.solids.is_empty() {
            continue;
        }
        let mut shapes = Vec::with_capacity(occurrence.solids.len());
        for occurrence_solid in &occurrence.solids {
            let solid_index = topology
                .solids
                .iter()
                .position(|solid| solid.step_id == occurrence_solid.solid)
                .ok_or_else(|| {
                    fail(format!(
                        "solid #{} was not decoded by the topology reader",
                        occurrence_solid.solid
                    ))
                })?;
            let shape = crate::imported::imported_shape_from_topology(
                &topology,
                solid_index,
                feature_id,
                &asset_sha256,
            )
            .map_err(fail)?;
            shapes.push(shape.descriptor_json());
        }
        let shape = if shapes.len() == 1 {
            shapes.remove(0)
        } else {
            json!({"kind": "compound", "shapes": shapes, "cuts": []})
        };
        let matrix = &occurrence.transform.matrix;
        let rotation = Mat3([
            [matrix[0][0], matrix[0][1], matrix[0][2]],
            [matrix[1][0], matrix[1][1], matrix[1][2]],
            [matrix[2][0], matrix[2][1], matrix[2][2]],
        ]);
        let translation = [matrix[0][3], matrix[1][3], matrix[2][3]];
        let name = if !occurrence.name.is_empty() {
            occurrence.name.clone()
        } else if !occurrence.product_name.is_empty() {
            occurrence.product_name.clone()
        } else {
            "imported".to_owned()
        };
        let mut item = json!({
            "name": name,
            "occurrence_id": occurrence.id.to_string(),
            "pose": {
                "rotation": rotation.0,
                "translation": translation,
            },
            "shape": shape,
        });
        if let Some(color) = occurrence.color {
            item["color"] = json!([color.r, color.g, color.b]);
        }
        occurrences.push(item);
    }
    if occurrences.is_empty() {
        return Err(fail("no solid geometry was found".to_owned()));
    }
    Ok(json!({"version": 1, "occurrences": occurrences}))
}

struct ParsedOccurrence {
    id: String,
    name: String,
    parent: Option<String>,
    color: Option<Value>,
    pose: Pose,
    shape: Shape,
}

fn parse_occurrences(
    metadata: &Value,
    asset: &str,
    feature_id: &str,
) -> Result<Vec<ParsedOccurrence>, WorkerError> {
    let items = metadata
        .get("occurrences")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            step_error(
                feature_id,
                format!("STEP asset `{asset}` metadata has no occurrences"),
            )
        })?;
    if items.is_empty() {
        return Err(step_error(
            feature_id,
            format!("STEP asset `{asset}` metadata has no geometry"),
        ));
    }
    let mut occurrences = Vec::with_capacity(items.len());
    for item in items {
        let name = str_field_opt(item, "name")
            .map_err(|message| step_error(feature_id, format!("STEP asset `{asset}`: {message}")))?
            .filter(|name| !name.is_empty())
            .unwrap_or("imported")
            .to_owned();
        let id = str_field_opt(item, "occurrence_id")
            .map_err(|message| step_error(feature_id, format!("STEP asset `{asset}`: {message}")))?
            .filter(|id| !id.is_empty())
            .unwrap_or(&name)
            .to_owned();
        let parent = str_field_opt(item, "parent")
            .map_err(|message| step_error(feature_id, format!("STEP asset `{asset}`: {message}")))?
            .filter(|parent| !parent.is_empty())
            .map(str::to_owned);
        let color = item
            .get("color")
            .filter(|value| value.is_array())
            .cloned();
        let pose = match item.get("pose") {
            None | Some(Value::Null) => Pose::IDENTITY,
            Some(pose) => pose_from_json(pose)
                .map_err(|message| step_error(feature_id, format!("STEP asset `{asset}`: {message}")))?,
        };
        let shape_value = item.get("shape").ok_or_else(|| {
            step_error(
                feature_id,
                format!("STEP asset `{asset}` occurrence `{name}` has no geometry"),
            )
        })?;
        let shape = shape_from_json(shape_value).map_err(|message| {
            step_error(
                feature_id,
                format!("STEP asset `{asset}` occurrence `{name}`: {message}"),
            )
        })?;
        let shape = if pose.rotation == Mat3::IDENTITY && pose.translation == [0.0, 0.0, 0.0] {
            shape
        } else {
            Shape::Transformed(Box::new(TransformedShape::wrap(
                shape,
                pose.rotation,
                pose.translation,
            )))
        };
        occurrences.push(ParsedOccurrence {
            id,
            name,
            parent,
            color,
            pose,
            shape,
        });
    }
    Ok(occurrences)
}

fn asset_stem(asset: &str) -> String {
    let trimmed = asset.rsplit('/').next().unwrap_or(asset);
    match trimmed.rfind('.') {
        Some(dot) if dot > 0 => trimmed[..dot].to_owned(),
        _ => trimmed.to_owned(),
    }
}

fn node_shape(
    index: usize,
    occurrences: &[ParsedOccurrence],
    children: &[Vec<usize>],
    visiting: &mut Vec<usize>,
) -> Result<Shape, String> {
    if visiting.contains(&index) {
        return Err(invalid_metadata("occurrence hierarchy contains a cycle"));
    }
    if visiting.len() > 64 {
        return Err(invalid_metadata("occurrence hierarchy is too deep"));
    }
    visiting.push(index);
    let mut shapes = vec![occurrences[index].shape.clone()];
    for &child in &children[index] {
        shapes.push(node_shape(child, occurrences, children, visiting)?);
    }
    visiting.pop();
    if shapes.len() == 1 {
        Ok(shapes.into_iter().next().unwrap())
    } else {
        Ok(Shape::Compound(CompoundShape::new(shapes)))
    }
}

fn node_json(
    index: usize,
    occurrences: &[ParsedOccurrence],
    children: &[Vec<usize>],
    visiting: &mut Vec<usize>,
) -> Result<Value, String> {
    if visiting.contains(&index) {
        return Err(invalid_metadata("occurrence hierarchy contains a cycle"));
    }
    if visiting.len() > 64 {
        return Err(invalid_metadata("occurrence hierarchy is too deep"));
    }
    visiting.push(index);
    let occurrence = &occurrences[index];
    let mut node = Map::new();
    node.insert("name".into(), json!(occurrence.name));
    let is_assembly = !children[index].is_empty();
    node.insert(
        "kind".into(),
        json!(if is_assembly { "assembly" } else { "solid" }),
    );
    node.insert("valid".into(), json!(true));
    if let Some(color) = &occurrence.color {
        node.insert("color".into(), color.clone());
    }
    node.insert("location".into(), json!(occurrence.pose.translation));
    node.insert("transform".into(), matrix4_json(occurrence.pose));
    if is_assembly {
        let mut child_nodes = Vec::with_capacity(children[index].len());
        for &child in &children[index] {
            child_nodes.push(node_json(child, occurrences, children, visiting)?);
        }
        node.insert("children".into(), Value::Array(child_nodes));
    }
    visiting.pop();
    Ok(Value::Object(node))
}

/// Import a candidate-exported STEP asset for a `step_import` feature.
pub fn import_feature(
    feature: &Value,
    feature_id: &str,
    source_root: &str,
) -> Result<(Shape, Value), WorkerError> {
    let params = feature.get("params").and_then(Value::as_object).ok_or_else(|| {
        WorkerError::invalid_parameter(
            "params",
            format!("Feature `{feature_id}` params must be an object"),
        )
        .feature(feature_id)
    })?;
    let asset = params.get("asset").and_then(Value::as_str).unwrap_or("");
    if !safe_asset_key(asset) {
        return Err(step_error(
            feature_id,
            "STEP import needs a safe managed asset key",
        ));
    }
    if source_root.is_empty() {
        return Err(step_error(
            feature_id,
            "STEP import has no staged source root",
        ));
    }
    let path = Path::new(source_root).join("assets").join(asset);
    let bytes = std::fs::read(&path).map_err(|error| {
        step_error(
            feature_id,
            format!("STEP asset `{asset}` could not be read: {error}"),
        )
    })?;
    let metadata = extract_metadata(&bytes, asset, feature_id)?;
    let occurrences = parse_occurrences(&metadata, asset, feature_id)?;

    let mut lookup = BTreeMap::<String, usize>::new();
    for (index, occurrence) in occurrences.iter().enumerate() {
        lookup.entry(occurrence.id.clone()).or_insert(index);
        lookup.entry(occurrence.name.clone()).or_insert(index);
    }
    let mut parents = vec![None; occurrences.len()];
    for (index, occurrence) in occurrences.iter().enumerate() {
        if let Some(parent) = &occurrence.parent {
            if let Some(&parent_index) = lookup.get(parent) {
                if parent_index != index {
                    parents[index] = Some(parent_index);
                }
            }
        }
    }
    let mut children = vec![Vec::new(); occurrences.len()];
    for (index, parent) in parents.iter().enumerate() {
        if let Some(parent) = parent {
            children[*parent].push(index);
        }
    }
    let roots: Vec<usize> = (0..occurrences.len())
        .filter(|index| parents[*index].is_none())
        .collect();
    if roots.is_empty() {
        return Err(step_error(
            feature_id,
            format!("STEP asset `{asset}` produced no free shapes"),
        ));
    }

    let mut hierarchy_nodes = Vec::with_capacity(roots.len());
    for &root in &roots {
        let mut visiting = Vec::new();
        let node = node_json(root, &occurrences, &children, &mut visiting).map_err(|message| {
            step_error(feature_id, format!("STEP asset `{asset}`: {message}"))
        })?;
        hierarchy_nodes.push(node);
    }

    let component = match params.get("component") {
        None | Some(Value::Null) => "",
        Some(Value::String(component)) => component.trim(),
        Some(_) => {
            return Err(step_error(
                feature_id,
                "STEP import component must be a string",
            ));
        }
    };
    let mut selected_component = String::new();
    let mut imported_name;
    let shape = if !component.is_empty() {
        let leaf = (0..occurrences.len())
            .find(|&index| occurrences[index].name == component && children[index].is_empty());
        let chosen = leaf.or_else(|| {
            (0..occurrences.len()).find(|&index| occurrences[index].name == component)
        });
        let Some(chosen) = chosen else {
            return Err(step_error(
                feature_id,
                format!("STEP component `{component}` was not found"),
            ));
        };
        selected_component = component.to_owned();
        imported_name = component.to_owned();
        let mut visiting = Vec::new();
        node_shape(chosen, &occurrences, &children, &mut visiting).map_err(|message| {
            step_error(feature_id, format!("STEP asset `{asset}`: {message}"))
        })?
    } else if roots.len() > 1 {
        let stem = asset_stem(asset);
        let matches: Vec<usize> = roots
            .iter()
            .copied()
            .filter(|index| occurrences[*index].name == stem)
            .collect();
        if matches.len() == 1 {
            imported_name = stem;
            let mut visiting = Vec::new();
            node_shape(matches[0], &occurrences, &children, &mut visiting).map_err(|message| {
                step_error(feature_id, format!("STEP asset `{asset}`: {message}"))
            })?
        } else {
            imported_name = occurrences[roots[0]].name.clone();
            let mut shapes = Vec::with_capacity(roots.len());
            for &root in &roots {
                let mut visiting = Vec::new();
                shapes.push(node_shape(root, &occurrences, &children, &mut visiting).map_err(
                    |message| {
                        step_error(feature_id, format!("STEP asset `{asset}`: {message}"))
                    },
                )?);
            }
            if shapes.len() == 1 {
                shapes.into_iter().next().unwrap()
            } else {
                Shape::Compound(CompoundShape::new(shapes))
            }
        }
    } else {
        let root = roots[0];
        imported_name = occurrences[root].name.clone();
        let mut visiting = Vec::new();
        node_shape(root, &occurrences, &children, &mut visiting).map_err(|message| {
            step_error(feature_id, format!("STEP asset `{asset}`: {message}"))
        })?
    };
    if imported_name.is_empty() {
        imported_name = "imported".to_owned();
    }

    let metadata = json!({
        "imported_name": imported_name,
        "imported_roots": roots.len(),
        "selected_component": selected_component,
        "units": "mm",
        "hierarchy": Value::Array(hierarchy_nodes),
        "asset": asset,
    });
    Ok((shape, metadata))
}
