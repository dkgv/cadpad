//! Typed operation registry. One definition drives document validation, the
//! worker plan contract and the JSON Schema exposed to desktop and agents.
use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const OP_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Length,
    Angle,
    Scalar,
    Count,
    Lengths,
    Lengths3,
    Angles3,
    Bool,
    UnitVector,
    Axis,
    EdgeSelector,
    Anchor,
    Text,
    Profile,
    /// Ordered millimetre points that define a sweep spine.
    Path,
    /// Ordered loft sections: each entry is a closed profile and an origin.
    Sections,
}

#[derive(Clone, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub ty: ParamType,
    pub required: bool,
    pub default: Option<&'static str>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub description: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationClass {
    Primitive,
    Cut,
    Finish,
}

#[derive(Clone, Debug)]
pub struct OperationSpec {
    pub kind: &'static str,
    pub class: OperationClass,
    pub operations: &'static [&'static str],
    pub params: &'static [ParamSpec],
    pub roles: &'static [&'static str],
    pub version: u32,
    pub description: &'static str,
}

const fn p(
    name: &'static str,
    ty: ParamType,
    required: bool,
    description: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required,
        default: None,
        minimum: None,
        maximum: None,
        description,
    }
}
const fn pd(
    name: &'static str,
    ty: ParamType,
    default: &'static str,
    description: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        ty,
        required: false,
        default: Some(default),
        minimum: None,
        maximum: None,
        description,
    }
}
const fn bounded(mut spec: ParamSpec, minimum: f64, maximum: f64) -> ParamSpec {
    spec.minimum = Some(minimum);
    spec.maximum = Some(maximum);
    spec
}

const AT: ParamSpec = pd(
    "at",
    ParamType::Lengths3,
    "[0, 0, 0]",
    "Origin of the primitive in part coordinates",
);
const AXIS: ParamSpec = pd(
    "axis",
    ParamType::Axis,
    "\"z\"",
    "Construction axis for the primitive",
);
const EDGES: ParamSpec = pd(
    "edges",
    ParamType::EdgeSelector,
    "\"all\"",
    "Which BRep edges the finish applies to",
);

const BOX: OperationSpec = OperationSpec {
    kind: "box",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        p("size", ParamType::Lengths3, true, "Box size on x, y and z"),
        AT,
        pd(
            "anchor",
            ParamType::Anchor,
            "\"corner\"",
            "Place `at` at the corner or centre",
        ),
    ],
    roles: &["top", "bottom", "x_min", "x_max", "y_min", "y_max"],
    version: OP_VERSION,
    description: "Axis-aligned rectangular solid",
};
const CYLINDER: OperationSpec = OperationSpec {
    kind: "cylinder",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Cylinder diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p("height", ParamType::Length, true, "Cylinder height"),
            0.0,
            1.0e7,
        ),
        AT,
        AXIS,
    ],
    roles: &["side", "top", "bottom"],
    version: OP_VERSION,
    description: "Cylinder along a principal axis",
};
const SPHERE: OperationSpec = OperationSpec {
    kind: "sphere",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Sphere diameter"),
            0.0,
            1.0e7,
        ),
        AT,
    ],
    roles: &["surface"],
    version: OP_VERSION,
    description: "Sphere centred at `at`",
};
const CONE: OperationSpec = OperationSpec {
    kind: "cone",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        bounded(
            p(
                "bottom_diameter",
                ParamType::Length,
                true,
                "Bottom diameter",
            ),
            0.0,
            1.0e7,
        ),
        bounded(
            p("top_diameter", ParamType::Length, true, "Top diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p("height", ParamType::Length, true, "Cone height"),
            0.0,
            1.0e7,
        ),
        AT,
        AXIS,
    ],
    roles: &["side", "top", "bottom"],
    version: OP_VERSION,
    description: "Truncated cone along a principal axis",
};
const HOLE: OperationSpec = OperationSpec {
    kind: "hole",
    class: OperationClass::Cut,
    operations: &["cut"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Hole diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "depth",
                ParamType::Length,
                false,
                "Blind hole depth from the surface under the hole; omit for through",
            ),
            0.0,
            1.0e7,
        ),
        p(
            "at",
            ParamType::Lengths,
            true,
            "Hole centre on the construction plane",
        ),
        pd(
            "through",
            ParamType::Bool,
            "true",
            "Cut entirely through the part; false when only depth is given",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Hole axis; a blind hole opens on the side it points to (z top, -z bottom)"),
    ],
    roles: &["wall", "floor", "top", "bottom"],
    version: OP_VERSION,
    description: "Cylindrical through or blind hole",
};
const HOLE_PATTERN: OperationSpec = OperationSpec {
    kind: "hole_pattern",
    class: OperationClass::Cut,
    operations: &["cut"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Hole diameter"),
            0.0,
            1.0e7,
        ),
        p("at", ParamType::Lengths, true, "Centre of the first hole"),
        bounded(
            p("columns", ParamType::Count, true, "Holes along x"),
            1.0,
            64.0,
        ),
        bounded(
            p("rows", ParamType::Count, true, "Holes along y"),
            1.0,
            64.0,
        ),
        bounded(
            p(
                "spacing_x",
                ParamType::Length,
                false,
                "Centre spacing along x",
            ),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "spacing_y",
                ParamType::Length,
                false,
                "Centre spacing along y",
            ),
            0.0,
            1.0e7,
        ),
        pd(
            "through",
            ParamType::Bool,
            "true",
            "Cut every hole through the part; false when only depth is given",
        ),
        bounded(
            p(
                "depth",
                ParamType::Length,
                false,
                "Blind depth of each hole from the surface under it; omit for through",
            ),
            0.0,
            1.0e7,
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Hole axis; blind holes open on the side it points to (z top, -z bottom)"),
    ],
    roles: &["wall", "floor", "top", "bottom"],
    version: OP_VERSION,
    description: "Rectangular grid of cylindrical holes",
};
const STEP_IMPORT: OperationSpec = OperationSpec {
    kind: "step_import",
    class: OperationClass::Primitive,
    operations: &["add", "intersect"],
    params: &[
        p(
            "asset",
            ParamType::Text,
            true,
            "Asset key declared in the document",
        ),
        p(
            "component",
            ParamType::Text,
            false,
            "Import only the named leaf component instead of the whole assembly",
        ),
    ],
    roles: &["body"],
    version: OP_VERSION,
    description: "Import a STEP solid from a managed project asset",
};
const EXTRUDE: OperationSpec = OperationSpec {
    kind: "extrude",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        p(
            "profile",
            ParamType::Profile,
            true,
            "Closed profile in the local XY plane",
        ),
        bounded(
            p(
                "height",
                ParamType::Length,
                false,
                "Blind extrusion height; omit when through",
            ),
            0.0,
            1.0e7,
        ),
        pd(
            "at",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Profile origin in part coordinates",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Extrusion direction"),
        pd(
            "symmetric",
            ParamType::Bool,
            "false",
            "Extrude height/2 in both directions from the profile plane",
        ),
        pd(
            "through",
            ParamType::Bool,
            "false",
            "For cuts, extrude far enough to clear the existing solid",
        ),
        p(
            "until",
            ParamType::Text,
            false,
            "Stop at an existing solid plane: top or bottom along the extrusion axis",
        ),
    ],
    roles: &["start", "end", "side", "inner"],
    version: OP_VERSION,
    description: "Extrude a closed profile along a principal axis",
};
const REVOLVE: OperationSpec = OperationSpec {
    kind: "revolve",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        p(
            "profile",
            ParamType::Profile,
            true,
            "Closed profile in the local XY plane",
        ),
        bounded(
            p(
                "angle",
                ParamType::Angle,
                false,
                "Revolve angle; omit for a full turn",
            ),
            0.0,
            360.0,
        ),
        pd(
            "at",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Axis origin in part coordinates",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Revolve axis"),
    ],
    roles: &["side", "start", "end"],
    version: OP_VERSION,
    description: "Revolve a closed profile about a principal axis",
};
const SWEEP: OperationSpec = OperationSpec {
    kind: "sweep",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        p(
            "profile",
            ParamType::Profile,
            true,
            "Closed profile in the plane normal to the first path segment",
        ),
        p(
            "path",
            ParamType::Path,
            true,
            "Legacy [x, y, z] points or a tagged path (polyline, line, arc, circle, helix, composite)",
        ),
        pd(
            "frame",
            ParamType::Text,
            "\"auto\"",
            "Sweep frame: auto follows the path, radial keeps one profile axis radial to the path axis, fixed keeps the initial orientation",
        ),
        pd(
            "twist",
            ParamType::Angle,
            "0",
            "Total twist of the profile about the section normal along the path",
        ),
        pd(
            "reverse",
            ParamType::Bool,
            "false",
            "Traverse the path from its end to its start",
        ),
    ],
    roles: &["start", "end", "side"],
    version: OP_VERSION,
    description: "Sweep a closed profile along a polyline or tagged path",
};
const LOFT: OperationSpec = OperationSpec {
    kind: "loft",
    class: OperationClass::Primitive,
    operations: &["add", "cut", "intersect", "split"],
    params: &[
        p(
            "sections",
            ParamType::Sections,
            true,
            "Ordered closed profiles with origins; at least two sections. Profiles are matched by point order (correspondence) and each section is placed on its local plane at `at`, rotated about its normal by `rotation` and uniformly scaled by `scale`.",
        ),
        pd(
            "ruled",
            ParamType::Bool,
            "false",
            "Build ruled surfaces between adjacent sections instead of a smooth loft",
        ),
        p(
            "guide",
            ParamType::Path,
            false,
            "Optional guide curve through the section origins; intermediate sections are sampled along it (endpoints must match the first and last section origins)",
        ),
        bounded(
            pd(
                "guide_steps",
                ParamType::Count,
                "4",
                "Intermediate sections inserted between adjacent sections when a guide curve is used",
            ),
            1.0,
            16.0,
        ),
    ],
    roles: &["start", "end", "side"],
    version: OP_VERSION,
    description: "Loft a solid through ordered closed profile sections with optional guide curve, taper and twist",
};
const THREAD: OperationSpec = OperationSpec {
    kind: "thread",
    class: OperationClass::Cut,
    operations: &["cut", "add"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Major thread diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p("pitch", ParamType::Length, true, "Axial pitch between adjacent starts"),
            0.0,
            1.0e7,
        ),
        bounded(
            p("length", ParamType::Length, true, "Threaded axial length"),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "depth",
                ParamType::Length,
                true,
                "Radial thread depth from major to minor diameter; explicit, never inferred from a fit class",
            ),
            0.0,
            1.0e7,
        ),
        bounded(
            pd(
                "starts",
                ParamType::Count,
                "1",
                "Number of interleaved thread starts; lead = starts * pitch",
            ),
            1.0,
            8.0,
        ),
        pd(
            "handedness",
            ParamType::Text,
            "\"right\"",
            "Helix handedness: right advances along +axis as the helix angle increases; left reverses it",
        ),
        pd(
            "internal",
            ParamType::Bool,
            "false",
            "Model an internal (nut) thread instead of an external (shaft) thread",
        ),
        pd("at", ParamType::Lengths3, "[0, 0, 0]", "Thread start on the axis"),
        pd("axis", ParamType::Axis, "\"z\"", "Thread axis"),
    ],
    roles: &["side"],
    version: OP_VERSION,
    description: "Modeled single- or multi-start thread groove cut or ridge on an existing solid. Diameter, pitch, depth, starts and hand are explicit dimensions; no standard, tolerance or fit compliance is claimed and no preset is substituted. Standards presets, relief and fit classes require an approved reference table before they may be labeled compliant.",
};
const PATTERN: OperationSpec = OperationSpec {
    kind: "pattern",
    class: OperationClass::Finish,
    operations: &["add"],
    params: &[
        p(
            "kind",
            ParamType::Text,
            true,
            "Pattern kind: circular, linear or path",
        ),
        bounded(
            p(
                "count",
                ParamType::Count,
                true,
                "Total number of instances including the existing body; bounded 2 to 64",
            ),
            2.0,
            64.0,
        ),
        p(
            "angle",
            ParamType::Angle,
            false,
            "Circular pattern: per-step angle in degrees between adjacent instances; omit for an evenly spaced full ring (360 / count)",
        ),
        pd(
            "center",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Circular pattern: point on the rotation axis",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Circular pattern: rotation axis"),
        pd(
            "step",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Linear pattern: translation between adjacent instances",
        ),
        p(
            "path",
            ParamType::Path,
            false,
            "Path pattern: curve along which copies are placed with their orientation following the path tangent",
        ),
    ],
    roles: &[],
    version: OP_VERSION,
    description: "Repeat the accumulated body in a circular, linear or path pattern and fuse the copies",
};
const TRANSFORM: OperationSpec = OperationSpec {
    kind: "transform",
    class: OperationClass::Finish,
    operations: &["add"],
    params: &[
        pd(
            "translate",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Translation applied to the accumulated body",
        ),
        pd(
            "rotate",
            ParamType::Angles3,
            "[0, 0, 0]",
            "Rotation in degrees about x, then y, then z through `about`",
        ),
        p(
            "mirror",
            ParamType::Axis,
            false,
            "Mirror across the x, y or z plane through `about`",
        ),
        pd(
            "about",
            ParamType::Lengths3,
            "[0, 0, 0]",
            "Pivot for rotation and mirroring",
        ),
    ],
    roles: &[],
    version: OP_VERSION,
    description: "Translate, rotate or mirror the accumulated body in place",
};
const SHELL: OperationSpec = OperationSpec {
    kind: "shell",
    class: OperationClass::Finish,
    operations: &[],
    params: &[
        bounded(
            p("thickness", ParamType::Length, true, "Wall thickness"),
            0.0,
            1.0e6,
        ),
        pd(
            "faces",
            ParamType::EdgeSelector,
            "\"top\"",
            "Faces removed to open the shell",
        ),
    ],
    roles: &["inner", "outer"],
    version: OP_VERSION,
    description: "Hollow a solid, optionally removing an opening face",
};
const COUNTERBORE: OperationSpec = OperationSpec {
    kind: "counterbore",
    class: OperationClass::Cut,
    operations: &["cut"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Through-hole diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "counterbore_diameter",
                ParamType::Length,
                true,
                "Counterbore diameter",
            ),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "counterbore_depth",
                ParamType::Length,
                true,
                "Counterbore depth",
            ),
            0.0,
            1.0e7,
        ),
        p(
            "at",
            ParamType::Lengths,
            true,
            "Hole centre on the construction plane",
        ),
        pd(
            "through",
            ParamType::Bool,
            "true",
            "Cut the pilot hole through the part",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Hole axis"),
    ],
    roles: &["wall", "counterbore_wall", "top", "bottom"],
    version: OP_VERSION,
    description: "Through hole with a cylindrical counterbore",
};
const COUNTERSINK: OperationSpec = OperationSpec {
    kind: "countersink",
    class: OperationClass::Cut,
    operations: &["cut"],
    params: &[
        bounded(
            p("diameter", ParamType::Length, true, "Through-hole diameter"),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "countersink_diameter",
                ParamType::Length,
                true,
                "Countersink top diameter",
            ),
            0.0,
            1.0e7,
        ),
        bounded(
            p(
                "angle",
                ParamType::Angle,
                false,
                "Included countersink angle",
            ),
            0.0,
            180.0,
        ),
        p(
            "at",
            ParamType::Lengths,
            true,
            "Hole centre on the construction plane",
        ),
        pd(
            "through",
            ParamType::Bool,
            "true",
            "Cut the pilot hole through the part",
        ),
        pd("axis", ParamType::Axis, "\"z\"", "Hole axis"),
    ],
    roles: &["wall", "countersink", "top", "bottom"],
    version: OP_VERSION,
    description: "Through hole with a conical countersink",
};
const POCKET: OperationSpec = OperationSpec {
    kind: "pocket",
    class: OperationClass::Cut,
    operations: &["cut"],
    params: &[
        bounded(
            p("size", ParamType::Lengths, true, "Rectangular pocket size"),
            0.0,
            1.0e7,
        ),
        bounded(
            p("depth", ParamType::Length, true, "Pocket depth"),
            0.0,
            1.0e7,
        ),
        p(
            "at",
            ParamType::Lengths,
            true,
            "Pocket centre on the top face",
        ),
    ],
    roles: &["wall", "floor", "top"],
    version: OP_VERSION,
    description: "Blind rectangular pocket cut down from the top face",
};
const OFFSET: OperationSpec = OperationSpec {
    kind: "offset",
    class: OperationClass::Finish,
    operations: &[],
    params: &[p(
        "distance",
        ParamType::Length,
        true,
        "Outward (positive) or inward offset",
    )],
    roles: &["surface"],
    version: OP_VERSION,
    description: "Offset every face of a solid by a uniform distance",
};
const FILLET: OperationSpec = OperationSpec {
    kind: "fillet",
    class: OperationClass::Finish,
    operations: &[],
    params: &[
        bounded(
            p("radius", ParamType::Length, true, "Fillet radius"),
            0.0,
            1.0e6,
        ),
        EDGES,
    ],
    roles: &["surface"],
    version: OP_VERSION,
    description: "Round selected BRep edges",
};
const CHAMFER: OperationSpec = OperationSpec {
    kind: "chamfer",
    class: OperationClass::Finish,
    operations: &[],
    params: &[
        bounded(
            p("distance", ParamType::Length, true, "Chamfer distance"),
            0.0,
            1.0e6,
        ),
        EDGES,
    ],
    roles: &["surface"],
    version: OP_VERSION,
    description: "Bevel selected BRep edges",
};

pub const OPERATIONS: &[OperationSpec] = &[
    BOX,
    CYLINDER,
    SPHERE,
    CONE,
    HOLE,
    HOLE_PATTERN,
    STEP_IMPORT,
    EXTRUDE,
    REVOLVE,
    SWEEP,
    LOFT,
    THREAD,
    PATTERN,
    TRANSFORM,
    COUNTERBORE,
    COUNTERSINK,
    POCKET,
    FILLET,
    CHAMFER,
    SHELL,
    OFFSET,
];

pub fn operation(kind: &str) -> Option<&'static OperationSpec> {
    OPERATIONS.iter().find(|operation| operation.kind == kind)
}

pub fn check_operation(kind: &str, operation: Option<&str>) -> Result<&'static OperationSpec> {
    let spec = self::operation(kind).ok_or_else(|| {
        Error::domain(
            "UNSUPPORTED_OPERATION",
            format!("Unknown native operation `{kind}`"),
        )
        .with_details(json!({"operation":kind,"supported":OPERATIONS.iter().map(|o| o.kind).collect::<Vec<_>>()}))
    })?;
    if let Some(operation) = operation
        && !spec.operations.contains(&operation)
    {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            format!("Operation `{kind}` does not support `{operation}`"),
        )
        .with_details(
            json!({"operation":kind,"requested":operation,"supported":spec.operations}),
        ));
    }
    Ok(spec)
}

pub fn param(spec: &OperationSpec, name: &str) -> Option<&'static ParamSpec> {
    spec.params.iter().find(|param| param.name == name)
}

fn type_schema(ty: ParamType) -> Value {
    match ty {
        ParamType::Length | ParamType::Angle | ParamType::Scalar | ParamType::Count => {
            json!({"$ref":"#/$defs/expression"})
        }
        ParamType::Lengths => json!({
            "type":"array",
            "minItems": 2,
            "maxItems": 3,
            "items":{"$ref":"#/$defs/expression"}
        }),
        ParamType::Lengths3 | ParamType::Angles3 | ParamType::UnitVector => json!({
            "type":"array",
            "minItems": 3,
            "maxItems": 3,
            "items":{"$ref":"#/$defs/expression"}
        }),
        ParamType::Bool => json!({"type":"boolean"}),
        ParamType::Axis => json!({"enum":["x","y","z","-x","-y","-z"]}),
        ParamType::Anchor => json!({"enum":["corner","center"]}),
        ParamType::Text => json!({"type":"string","minLength":1}),
        ParamType::Profile => json!({"$ref":"#/$defs/profile"}),
        ParamType::Path => json!({"$ref":"#/$defs/path"}),
        ParamType::Sections => json!({
            "type":"array",
            "minItems":2,
            "maxItems":32,
            "items":{
                "type":"object",
                "additionalProperties":false,
                "required":["profile"],
                "properties":{
                    "profile":{"$ref":"#/$defs/profile"},
                    "at":{
                        "type":"array",
                        "minItems":3,
                        "maxItems":3,
                        "items":{"$ref":"#/$defs/expression"},
                        "default":[0,0,0]
                    },
                    "rotation":{"$ref":"#/$defs/expression","description":"Twist rotation in degrees about the section normal","default":0},
                    "scale":{"$ref":"#/$defs/expression","description":"Positive uniform scale about the section pivot","default":1},
                    "alignment":{"enum":["raw","center"],"description":"Map the profile origin or its bounding centre to `at`","default":"raw"},
                    "center":{
                        "type":"array",
                        "minItems":2,
                        "maxItems":2,
                        "items":{"$ref":"#/$defs/expression"},
                        "description":"Optional pivot in profile coordinates for rotation and scale"
                    }
                }
            }
        }),
        ParamType::EdgeSelector => json!({
            "enum":["all","vertical","outer_vertical","horizontal","top","bottom","x","y","z"]
        }),
    }
}

pub const EDGE_KEYWORDS: &[&str] = &[
    "all",
    "vertical",
    "outer_vertical",
    "horizontal",
    "top",
    "bottom",
    "x",
    "y",
    "z",
];

/// Role syntax for the S1 edge query grammar: `<feature-id>/<role>`.
pub fn valid_face_role(role: &str) -> bool {
    let mut parts = role.split('/');
    let Some(feature) = parts.next() else {
        return false;
    };
    let Some(face_role) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || feature.is_empty() || face_role.is_empty() {
        return false;
    }
    let valid_part = |part: &str| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-'))
    };
    valid_part(feature) && valid_part(face_role)
}

fn valid_edge_count(value: &Value) -> bool {
    match value {
        Value::Number(number) => number
            .as_u64()
            .is_some_and(|count| count >= 1 && count <= 1024),
        _ => false,
    }
}

/// Validate the S1 edge selector grammar. Keyword strings are always accepted;
/// the query-list form is only accepted for the `edges` parameter.
pub fn validate_edge_selector(value: &Value, allow_queries: bool) -> std::result::Result<(), String> {
    if let Some(keyword) = value.as_str() {
        if EDGE_KEYWORDS.contains(&keyword) {
            return Ok(());
        }
        return Err(format!("unsupported edge selector `{keyword}`"));
    }
    if !allow_queries {
        return Err("edge selector must be a keyword string".into());
    }
    let Some(queries) = value.as_array() else {
        return Err("edge selector must be a keyword string or a list of queries".into());
    };
    if queries.is_empty() {
        return Err("edge query list must not be empty".into());
    }
    if queries.len() > 64 {
        return Err("edge query list has more than 64 queries".into());
    }
    for (index, query) in queries.iter().enumerate() {
        let Some(object) = query.as_object() else {
            return Err(format!("edge query {index} must be an object"));
        };
        for key in object.keys() {
            if !matches!(
                key.as_str(),
                "between" | "of" | "keyword" | "count" | "radius" | "distance"
            ) {
                return Err(format!("edge query {index} has unknown key `{key}`"));
            }
        }
        for key in ["radius", "distance"] {
            if let Some(value) = object.get(key) {
                let valid = match value {
                    Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
                    Value::String(text) => !text.is_empty() && text.len() <= 1024,
                    _ => false,
                };
                if !valid {
                    return Err(format!(
                        "edge query {index} `{key}` must be a finite length expression"
                    ));
                }
            }
        }
        if let Some(count) = object.get("count")
            && !valid_edge_count(count)
        {
            return Err(format!("edge query {index} `count` must be an integer >= 1"));
        }
        let has_between = object.contains_key("between");
        let has_of = object.contains_key("of");
        if has_between == has_of {
            return Err(format!(
                "edge query {index} needs exactly one of `between` or `of`"
            ));
        }
        if has_between {
            if object.contains_key("keyword") {
                return Err(format!(
                    "edge query {index} `keyword` is only valid with `of`"
                ));
            }
            let Some(roles) = object.get("between").and_then(Value::as_array) else {
                return Err(format!("edge query {index} `between` must be a list of two roles"));
            };
            if roles.len() != 2 {
                return Err(format!("edge query {index} `between` needs exactly two roles"));
            }
            for role in roles {
                match role.as_str() {
                    Some(role) if valid_face_role(role) => {}
                    _ => {
                        return Err(format!(
                            "edge query {index} has a malformed face role"
                        ));
                    }
                }
            }
        } else {
            match object.get("of").and_then(Value::as_str) {
                Some(role) if valid_face_role(role) => {}
                _ => {
                    return Err(format!("edge query {index} has a malformed `of` face role"));
                }
            }
            if let Some(keyword) = object.get("keyword") {
                match keyword.as_str() {
                    Some(keyword) if EDGE_KEYWORDS.contains(&keyword) => {}
                    _ => {
                        return Err(format!(
                            "edge query {index} has an unsupported `keyword`"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn edge_selector_schema(allow_queries: bool) -> Value {
    let keywords = json!(["all","vertical","outer_vertical","horizontal","top","bottom","x","y","z"]);
    if !allow_queries {
        return json!({"enum": keywords});
    }
    let role_schema = json!({
        "type":"string",
        "pattern":"^[A-Za-z][A-Za-z0-9_.:-]*/[A-Za-z][A-Za-z0-9_.:-]*$"
    });
    json!({
        "oneOf":[
            {"enum": keywords},
            {
                "type":"array",
                "minItems":1,
                "maxItems":64,
                "items":{
                    "oneOf":[
                        {
                            "type":"object",
                            "additionalProperties":false,
                            "required":["between"],
                            "properties":{
                                "between":{"type":"array","minItems":2,"maxItems":2,"items":role_schema},
                                "count":{"type":"integer","minimum":1,"maximum":1024},
                                "radius":{"$ref":"#/$defs/expression"},
                                "distance":{"$ref":"#/$defs/expression"}
                            }
                        },
                        {
                            "type":"object",
                            "additionalProperties":false,
                            "required":["of"],
                            "properties":{
                                "of":role_schema,
                                "keyword":{"enum":keywords},
                                "count":{"type":"integer","minimum":1,"maximum":1024},
                                "radius":{"$ref":"#/$defs/expression"},
                                "distance":{"$ref":"#/$defs/expression"}
                            }
                        }
                    ]
                }
            }
        ]
    })
}

pub fn param_schema(param: &ParamSpec) -> Value {
    let mut schema = type_schema(param.ty);
    if param.ty == ParamType::EdgeSelector {
        schema = edge_selector_schema(param.name == "edges");
    }
    // Fixed keyword parameters keep a closed enum even though their stored
    // expression type is Text or Axis.
    if param.name == "frame" && param.ty == ParamType::Text {
        schema = json!({"enum":["auto","radial","fixed"]});
    } else if param.name == "kind" && param.ty == ParamType::Text {
        schema = json!({"enum":["circular","linear","path"]});
    } else if param.name == "handedness" && param.ty == ParamType::Text {
        schema = json!({"enum":["right","left"]});
    } else if param.name == "mirror" && param.ty == ParamType::Axis {
        schema = json!({"enum":["x","y","z"]});
    }
    if let Some(map) = schema.as_object_mut() {
        map.insert("x-cadpad-type".into(), json!(format!("{:?}", param.ty)));
        map.insert("description".into(), json!(param.description));
        if let Some(default) = param.default {
            if let Ok(value) = serde_json::from_str(default) {
                map.insert("default".into(), value);
            }
        }
        if let Some(minimum) = param.minimum {
            map.insert("minimum".into(), json!(minimum));
        }
        if let Some(maximum) = param.maximum {
            map.insert("maximum".into(), json!(maximum));
        }
    }
    schema
}

/// JSON Schema for the native document. Generated, never hand-maintained.
pub fn document_schema() -> Value {
    let operations: Vec<Value> = OPERATIONS
        .iter()
        .map(|operation| {
            let properties: BTreeMap<String, Value> = operation
                .params
                .iter()
                .map(|param| (param.name.to_string(), param_schema(param)))
                .collect();
            let required: Vec<&str> = operation
                .params
                .iter()
                .filter(|param| param.required)
                .map(|param| param.name)
                .collect();
            json!({
                "type":"object",
                "additionalProperties":false,
                "properties": {
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"const":operation.kind},
                    "operation":{"enum": if operation.operations.is_empty() { vec![] } else { operation.operations.to_vec() }},
                    "suppressed":{"type":"boolean"},
                    "params":{"type":"object","additionalProperties":false,"properties":properties,"required":required}
                },
                "required":["id","kind","params"]
            })
        })
        .collect();
    json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "$id":"https://cadpad.app/schema/native-document-v1.json",
        "title":"Cadpad native model",
        "type":"object",
        "additionalProperties":false,
        "required":["schema","version","name","units","parameters","parts","occurrences","outputs"],
        "properties":{
            "schema":{"const":"cadpad.native/1"},
            "version":{"const":1},
            "name":{"type":"string","minLength":1,"maxLength":128},
            "description":{"type":"string","maxLength":4096},
            "based_on":{"type":"string","maxLength":240,"description":"Project-relative STL or STEP file this model was remade from; provenance only"},
            "units":{"const":"mm"},
            "parameters":{"type":"object","maxProperties":256,"additionalProperties":{"$ref":"#/$defs/parameter"}},
            "materials":{"type":"object","additionalProperties":{"$ref":"#/$defs/material"}},
            "assets":{"type":"object","maxProperties":256,"additionalProperties":{"$ref":"#/$defs/asset"}},
            "frames":{"type":"object","maxProperties":256,"additionalProperties":{"$ref":"#/$defs/frame"}},
            "parts":{"type":"array","maxItems":256,"items":{"$ref":"#/$defs/part"}},
            "occurrences":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/occurrence"}},
            "outputs":{"type":"array","maxItems":64,"items":{"$ref":"#/$defs/output"}},
            "annotations":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/annotation"}},
            "mates":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/mate"}},
            "joints":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/joint"}},
            "constraints":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/constraint"}},
            "mounts":{"type":"array","maxItems":1024,"items":{"$ref":"#/$defs/mount"}}
        },
        "$defs":{
            "expression":{"oneOf":[
                {"type":"number"},
                {"type":"string","minLength":1,"maxLength":1024}
            ]},
            "parameter":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "value":{"$ref":"#/$defs/expression"},
                    "expression":{"$ref":"#/$defs/expression"},
                    "unit":{"type":"string","enum":["mm","cm","m","in","deg","rad","scalar"]},
                    "minimum":{"type":"number"},
                    "maximum":{"type":"number"},
                    "description":{"type":"string","maxLength":240}
                },
                "oneOf":[{"required":["value"]},{"required":["expression"]}]
            },
            "material":{
                "type":"object","additionalProperties":false,
                "properties":{"density_kg_m3":{"type":"number","exclusiveMinimum":0},"description":{"type":"string"}},
                "required":["density_kg_m3"]
            },
            "path":{
                "description":"Legacy point array or tagged path. Origins are explicit (`start`/`center`), axes are principal axes, and every degenerate case is rejected: zero-length lines/polyline segments, non-positive radii/pitch/lead/height, zero or over-360 arc sweeps, and composite gaps above 1e-5 mm.",
                "oneOf":[
                    {"type":"array","minItems":2,"maxItems":64,"description":"Legacy ordered millimetre [x, y, z] points; consecutive points must differ (no zero-length segment)","items":{
                        "type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}
                    }},
                    {"type":"object","additionalProperties":false,"description":"Ordered polyline points in part coordinates; 2 to 256 points, no zero-length segments","properties":{
                        "kind":{"const":"polyline","description":"Tagged polyline path"},
                        "points":{"type":"array","minItems":2,"maxItems":256,"description":"Polyline vertices in millimetres; consecutive points must differ","items":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}}}
                    },"required":["kind","points"]},
                    {"type":"object","additionalProperties":false,"description":"Straight line segment from `start` to `end`; zero length is rejected","properties":{
                        "kind":{"const":"line","description":"Tagged line path"},
                        "start":{"type":"array","minItems":3,"maxItems":3,"description":"Origin of the line in part coordinates (mm)","items":{"$ref":"#/$defs/expression"}},
                        "end":{"type":"array","minItems":3,"maxItems":3,"description":"End of the line in part coordinates (mm)","items":{"$ref":"#/$defs/expression"}}
                    },"required":["kind","start","end"]},
                    {"type":"object","additionalProperties":false,"description":"Circular arc about `center` with positive radius; start angle is measured from the axis basis u direction, positive sweep follows the right-hand rule about `axis`","properties":{
                        "kind":{"const":"arc","description":"Tagged circular arc path"},
                        "center":{"type":"array","minItems":3,"maxItems":3,"description":"Arc centre (origin of the construction axis) in part coordinates","items":{"$ref":"#/$defs/expression"}},
                        "radius":{"$ref":"#/$defs/expression","description":"Arc radius; must be positive"},
                        "start_angle":{"$ref":"#/$defs/expression","description":"Start angle in degrees measured in the plane normal to `axis`","default":0},
                        "sweep_angle":{"$ref":"#/$defs/expression","description":"Signed sweep angle in degrees; must be non-zero and at most 360 in magnitude"},
                        "axis":{"enum":["x","y","z","-x","-y","-z"],"description":"Arc axis (normal of the arc plane)","default":"z"}
                    },"required":["kind","center","radius","sweep_angle"]},
                    {"type":"object","additionalProperties":false,"description":"Closed circular path about `center`; starts at angle zero in the axis basis","properties":{
                        "kind":{"const":"circle","description":"Tagged full circle path"},
                        "center":{"type":"array","minItems":3,"maxItems":3,"description":"Circle centre (origin of the construction axis) in part coordinates","items":{"$ref":"#/$defs/expression"}},
                        "radius":{"$ref":"#/$defs/expression","description":"Circle radius; must be positive"},
                        "axis":{"enum":["x","y","z","-x","-y","-z"],"description":"Circle axis (normal of the circle plane)","default":"z"}
                    },"required":["kind","center","radius"]},
                    {"type":"object","additionalProperties":false,"description":"Helical path about `center` along `axis`: radius advances around the axis while `height` advances axially. Right-handed helices advance along +axis as the angle increases; left-handed helices advance along -axis. `lead` is the axial advance per full turn and defaults to `pitch`; when `lead` is set it overrides `pitch` for the helix shape while both remain part of the path record.","properties":{
                        "kind":{"const":"helix","description":"Tagged helix path"},
                        "center":{"type":"array","minItems":3,"maxItems":3,"description":"Origin of the helix axis in part coordinates","items":{"$ref":"#/$defs/expression"}},
                        "radius":{"$ref":"#/$defs/expression","description":"Helix radius; must be positive"},
                        "pitch":{"$ref":"#/$defs/expression","description":"Axial advance per turn of a single start; must be positive"},
                        "height":{"$ref":"#/$defs/expression","description":"Axial height covered along `axis`; must be positive and at most 512 turns"},
                        "handedness":{"enum":["right","left"],"description":"Helix handedness: right advances +axis as the angle increases, left advances -axis","default":"right"},
                        "axis":{"enum":["x","y","z","-x","-y","-z"],"description":"Helix axis","default":"z"},
                        "start_angle":{"$ref":"#/$defs/expression","description":"Start angle in degrees in the plane normal to `axis`","default":0},
                        "lead":{"$ref":"#/$defs/expression","description":"Optional axial advance per full turn in millimetres; defaults to `pitch` and must be positive. Multi-start threads use lead = starts * pitch."}
                    },"required":["kind","center","radius","pitch","height"]},
                    {"type":"object","additionalProperties":false,"description":"Ordered connected path segments; adjacent starts must meet within 1e-5 mm, nesting depth is bounded and total segments are bounded","properties":{
                        "kind":{"const":"composite","description":"Tagged composite path"},
                        "segments":{"type":"array","minItems":1,"maxItems":16,"description":"Ordered path segments; each segment's start must meet the previous segment's end within 1e-5 mm","items":{"$ref":"#/$defs/path"}}
                    },"required":["kind","segments"]}
                ]
            },
            "profile":{
                "description":"Closed sketch profile in a local XY plane; feature placement (`at` and `axis`) maps that local plane into part coordinates. Profiles support one level of nested inner loops (`holes`): each hole is a closed loop strictly inside the outer loop, holes must not intersect, and holes cannot contain further loops. Bulged polygon arcs stay exact in the kernel; Bézier and B-spline profiles are sampled only for self-intersection and containment validation.",
                "oneOf":[
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"polygon"},
                        "points":{"type":"array","minItems":3,"maxItems":4096,"items":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}}},
                        "bulges":{"type":"array","minItems":3,"maxItems":4096,"description":"Per-segment tangent bulge (tan of a quarter included angle); 0 is a line","items":{"$ref":"#/$defs/expression"}},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","points"]},
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"bezier"},
                        "points":{"type":"array","minItems":2,"maxItems":64,"description":"Bezier control points in the sketch plane","items":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}}},
                        "closed":{"type":"boolean","default":true,"description":"Close the loop with a line segment when endpoints differ"},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","points"]},
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"bspline"},
                        "points":{"type":"array","minItems":3,"maxItems":128,"items":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}}},
                        "degree":{"enum":[2,3],"default":3},
                        "closed":{"type":"boolean","default":true,"description":"Close the loop with a line segment when endpoints differ"},
                        "periodic":{"type":"boolean","default":false,"description":"Build a periodic closed B-spline through the points"},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","points"]},
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"rectangle"},
                        "size":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}},
                        "center":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","size"]},
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"circle"},
                        "diameter":{"$ref":"#/$defs/expression"},
                        "center":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","diameter"]},
                    {"type":"object","additionalProperties":false,"properties":{
                        "kind":{"const":"slot"},
                        "length":{"$ref":"#/$defs/expression"},
                        "width":{"$ref":"#/$defs/expression"},
                        "center":{"type":"array","minItems":2,"maxItems":2,"items":{"$ref":"#/$defs/expression"}},
                        "holes":{"type":"array","maxItems":32,"description":"Inner closed loops cut out of the profile","items":{"$ref":"#/$defs/profile"}}
                    },"required":["kind","length","width"]}
                ]
            },
            "annotation":{
                "type":"object","additionalProperties":false,
                "description":"Cosmetic or dimensional intent only. Annotations are stored with the document and keyed separately from geometry; they never create, cut or alter a solid. A thread annotation records an intended thread but does not model it: use a thread feature or an explicit profile + helix + sweep. No standard, tolerance or fit class is implied unless an approved reference table validates it.",
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$","description":"Annotation ID, unique within the document"},
                    "label":{"type":"string","maxLength":240,"description":"Human-readable label shown in the UI"},
                    "part":{"type":"string","description":"Optional part ID the annotation belongs to"},
                    "parameter":{"type":"string","description":"Optional parameter name the annotation references"},
                    "kind":{"type":"string","maxLength":64,"description":"Free annotation kind such as thread, dimension or note. Cosmetic intent only; never geometry and never a compliance claim."},
                    "value":{"description":"Finite JSON value carrying the annotation payload; cosmetic intent only, never used by the geometry kernel"}
                },
                "required":["id"]
            },
            "sketch_constraint":{
                "type":"object","additionalProperties":false,
                "description":"Definition-only contract for a separate dimensional sketch constraint evaluator. Geometry operations never invoke a general solver: a sketch evaluator (when implemented) resolves only declared sketch variables and dimensional constraints before a profile is emitted, and never changes solid geometry directly. No general 2D solver is implemented in this version.",
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"enum":["coincident","horizontal","vertical","distance","angle","radius","tangent","equal"]},
                    "profile":{"type":"string","description":"Named sketch/profile the constraint edits"},
                    "target":{"type":"string","description":"Constrained sketch entity or dimension name"},
                    "value":{"$ref":"#/$defs/expression"},
                    "unit":{"type":"string","enum":["mm","deg","scalar"]}
                },
                "required":["id","kind"]
            },
            "frame":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "name":{"type":"string","maxLength":128},
                    "kind":{"enum":["frame","plane","axis","point"]},
                    "project_onto":{"type":"string","description":"Plane frame id to project this origin onto"},
                    "origin":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                    "rotation":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                    "direction":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                    "offset":{"$ref":"#/$defs/expression","description":"Signed offset along the frame direction"}
                }
            },
            "asset":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","minLength":1},
                    "sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                    "kind":{"enum":["step","stl"]}
                },
                "required":["path"]
            },
            "part":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "name":{"type":"string","minLength":1,"maxLength":128},
                    "material":{"type":"string"},
                    "color":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":0,"maximum":1}},
                    "link":{"type":"object","additionalProperties":false,
                        "description":"Link an entire project-relative .cadpad assembly, or specify part for one component in local coordinates. Place with occurrences.",
                        "properties":{"path":{"type":"string","pattern":"[.]cadpad$"},"part":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},"digest":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"Optional SHA-256 of linked file bytes; a changed source fails closed until relinked"},"revision":{"type":"string","minLength":1,"maxLength":128,"description":"Optional expected linked content revision (document digest or bytes hash)"}},
                        "required":["path"]},
                    "features":{"type":"array","maxItems":256,"items":{"oneOf":operations}},
                    "references":{"type":"array","maxItems":256,"items":{"$ref":"#/$defs/reference"}},
                    "parameter_overrides":{"type":"object","maxProperties":256,"description":"Explicit per-part parameter overrides; an independent variant carries its own values and cache key.","additionalProperties":{"$ref":"#/$defs/expression"}}
                },
                "required":["id","name"],
                "if":{"required":["link"]},
                "then":{"properties":{"features":{"maxItems":0},"references":{"maxItems":0},"parameter_overrides":{"maxProperties":0}}},
                "else":{"required":["features"]}
            },
            "reference":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "feature":{"type":"string"},
                    "role":{"type":"string"},
                    "slot":{"enum":["body","tool","profile","path","frame","measurement","output"],"description":"Optional typed reference slot; when present it must agree with the role-implied slot"},
                    "expected":{"enum":["one","optional","many"]}
                },
                "required":["id","feature","role","expected"]
            },
            "occurrence":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "name":{"type":"string","minLength":1,"maxLength":128},
                    "part":{"type":"string"},
                    "placements":{"type":"object","description":"Replace source-local poses by child occurrence ID for this whole-file instance.",
                        "additionalProperties":{"type":"object","additionalProperties":false,"required":["position","rotation"],"properties":{
                            "position":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}},
                            "rotation":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}}
                        }}},
                    "parent":{"type":"string"},
                    "frame":{"type":"string"},
                    "pattern":{
                        "oneOf":[
                            {"type":"object","additionalProperties":false,"properties":{
                                "kind":{"const":"linear"},
                                "count":{"$ref":"#/$defs/expression"},
                                "step":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}}
                            },"required":["kind","count","step"]},
                            {"type":"object","additionalProperties":false,"properties":{
                                "kind":{"const":"circular"},
                                "count":{"$ref":"#/$defs/expression"},
                                "angle":{"$ref":"#/$defs/expression"},
                                "center":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                                "axis":{"enum":["x","y","z"]}
                            },"required":["kind","count","angle","center"]}
                        ]
                    },
                    "mirror":{
                        "type":"object","additionalProperties":false,
                        "properties":{
                            "plane":{"enum":["x","y","z"]},
                            "offset":{"$ref":"#/$defs/expression"}
                        }
                    },
                    "position":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                    "rotation":{"type":"array","minItems":3,"maxItems":3,"items":{"$ref":"#/$defs/expression"}},
                    "visible":{"type":"boolean"},
                    "color":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}},
                    "fastener":{
                        "type":"object","additionalProperties":false,
                        "properties":{
                            "kind":{"type":"string","minLength":1,"maxLength":64},
                            "size":{"type":"string","minLength":1,"maxLength":64},
                            "length":{"type":"number","exclusiveMinimum":0},
                            "mates":{"type":"array","maxItems":16,"items":{"type":"string"}}
                        },
                        "required":["kind","size"]
                    }
                },
                "required":["id","name","part"]
            },
            "output":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string"},
                    "occurrences":{"type":"array","minItems":1,"maxItems":1024,"items":{"type":"string"}},
                    "formats":{"type":"array","items":{"enum":["step","stl"]}}
                },
                "required":["id","occurrences"]
            },
            "mate":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"enum":["coincident","concentric","tangent","centered","flush"]},
                    "moving":{"type":"string"},
                    "fixed":{"type":"string"},
                    "moving_feature":{"type":"string"},
                    "fixed_feature":{"type":"string"},
                    "offset_mm":{"type":"number"},
                    "axis":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}},
                    "angle_deg":{"type":"number"}
                },
                "required":["id","kind","moving","fixed"]
            },
            "joint":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"enum":["fixed","prismatic","revolute","path"]},
                    "parent":{"type":"string"},
                    "child":{"type":"string"},
                    "parent_frame":{"type":"string","description":"Named frame whose origin the joint turns about, in model coordinates. Without one, the child's own origin"},
                    "child_frame":{"type":"string","description":"Used when parent_frame is absent"},
                    "axis":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"},"description":"Direction to turn about or slide along, in model coordinates"},
                    "initial":{"type":"number","description":"Value in the built model: degrees for revolute, millimetres for prismatic"},
                    "limits":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"},"description":"Lowest and highest value, in the unit of initial"}
                },
                "required":["id","kind","child"]
            },
            "constraint":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "kind":{"enum":["gear","coincident","distance","angle","parallel","perpendicular"]},
                    "target_a":{"type":"string"},
                    "target_b":{"type":"string"},
                    "feature_a":{"type":"string"},
                    "feature_b":{"type":"string"},
                    "value":{"type":"number"},
                    "ratio":{"type":"number"},
                    "offset":{"type":"number"},
                    "backlash":{"type":"number"}
                },
                "required":["id","kind"]
            },
            "mount":{
                "type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_.:-]{0,127}$"},
                    "occurrence":{"type":"string"},
                    "face_ref":{"type":"string"},
                    "opening_refs":{"type":"array","items":{"type":"string"}},
                    "fastener":{
                        "type":"object","additionalProperties":false,
                        "properties":{
                            "kind":{"type":"string","minLength":1,"maxLength":64},
                            "size":{"type":"string","minLength":1,"maxLength":64},
                            "length":{"type":"number","exclusiveMinimum":0},
                            "mates":{"type":"array","maxItems":16,"items":{"type":"string"}}
                        },
                        "required":["kind","size"]
                    }
                },
                "required":["id","occurrence","face_ref"]
            }
        }
    })
}

pub fn capabilities() -> Value {
    json!({
        "protocol":"cadpad-native-1",
        "document_version":1,
        "op_version":OP_VERSION,
        "operations":OPERATIONS.iter().map(|operation| json!({
            "kind":operation.kind,
            "version":operation.version,
            "description":operation.description,
            "class":operation.class,
            "operations":operation.operations,
            "roles":operation.roles,
            "params":operation.params.iter().map(|param| json!({
                "name":param.name,
                "type":param.ty,
                "required":param.required,
                "default":param.default.and_then(|text| serde_json::from_str::<Value>(text).ok()),
                "minimum":param.minimum,
                "maximum":param.maximum,
                "description":param.description,
            })).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "units":["mm","cm","m","in"],
        "angles":["deg","rad"],
        "sketch_constraint_evaluator":{
            "status":"definition_only",
            "scope":"Dimensional sketch editing constraints are evaluated separately from geometry. No general 2D constraint solver is implemented; profiles remain bounded expressions resolved before feature parameters.",
            "supported":["coincident","horizontal","vertical","distance","angle","radius","tangent","equal"],
            "geometry_operations_may_run_solver":false
        },
        "thread_standards":{
            "presets":[],
            "compliance_claims":false,
            "note":"Thread diameter, pitch, depth, starts and hand are explicit dimensions. Standards tables, tolerances, relief and fit classes require an approved reference table before a preset may be labeled compliant."
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_is_valid_and_covers_every_operation() {
        let schema = document_schema();
        jsonschema::meta::validate(&schema).unwrap();
        let text = schema.to_string();
        for operation in OPERATIONS {
            assert!(text.contains(operation.kind));
        }
    }
}
