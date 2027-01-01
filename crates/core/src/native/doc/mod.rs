//! Versioned, human-readable native model document. Rust owns the document,
//! its typed parameters and the evaluation graph; OCCT only executes a plan.
use super::expr::Parameter;
use super::generator::{GeneratedFeatureInfo, Generator};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod document;
mod helpers;
mod plan;


pub use document::{reuse_counters, reset_reuse_counters};
pub use plan::ReferenceDiagnostic;


pub const SCHEMA: &str = "cadpad.native/1";
pub const VERSION: u32 = 1;
pub const KERNEL_ID: &str = super::compat::KERNEL_ID;
pub const PLAN_VERSION: u32 = 1;
pub const MAX_PARTS: usize = 256;
pub const MAX_FEATURES: usize = 256;
pub const MAX_OCCURRENCES: usize = 1024;
pub const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn looks_like_python(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    trimmed.starts_with("import ")
        || trimmed.starts_with("from ")
        || trimmed.starts_with("#!")
        || trimmed.contains("import cadquery")
        || trimmed.contains("from cadquery")
}

pub(super) fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && id.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

pub(super) fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::domain(code, message)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub schema: String,
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Project-relative path of the STL or STEP file this model was remade from;
    /// provenance only, never geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    pub units: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, Parameter>,
    #[serde(default)]
    pub materials: BTreeMap<String, Material>,
    /// External files this document may reference. Paths are project-relative;
    /// the bytes live in the managed asset store, never in the model JSON.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, Asset>,
    /// Named local coordinate systems shared by occurrences.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub frames: BTreeMap<String, Frame>,
    /// Authored procedural generator definitions. Only the managed source
    /// digest, input bindings and the output contract are stored; evaluated
    /// features are caches.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub generators: BTreeMap<String, Generator>,
    /// Declared upstream measurements. Geometry-dependent generator inputs must
    /// name one of these records instead of reading an upstream solid
    /// implicitly, so the dependency edge is explicit and revisable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub measurements: BTreeMap<String, Measurement>,
    pub parts: Vec<Part>,
    #[serde(default)]
    pub occurrences: Vec<Occurrence>,
    #[serde(default)]
    pub outputs: Vec<Output>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    /// Placement mates between occurrences. Coincident/flush mates with an
    /// optional `offset_mm` adjust the moving occurrence's world translation
    /// along +Z relative to the fixed occurrence during compile. Concentric,
    /// tangent and centered still validate only (full BRep face solving is E10).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mates: Vec<MateRecord>,
    /// Typed kinematic joints between occurrences (E10/K06).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joints: Vec<JointRecord>,
    /// Typed assembly/mechanism constraints referencing joints, occurrences or features.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<ConstraintRecord>,
    /// Typed mounting interfaces connecting occurrence faces and fastener openings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<MountInterfaceRecord>,
}

/// One declared upstream measurement: the role is published by a feature in
/// this document and the value is an author-declared parameter expression in
/// the record's unit. The dependency edge `measurement -> feature` is part of
/// the compiled graph, so a missing feature or unpublished role is reported as
/// a missing edge with its complete path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    pub feature: String,
    pub role: String,
    #[serde(default = "default_measurement_unit")]
    pub unit: String,
    /// Number or parameter expression, evaluated in `unit`.
    pub value: Value,
}

fn default_measurement_unit() -> String {
    "mm".into()
}

/// A typed placement mate between two occurrence references. Feature/role
/// fields name document references or roles; they are not mesh hash ids.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MateRecord {
    pub id: String,
    pub kind: String,
    pub moving: String,
    pub fixed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_feature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_feature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_deg: Option<f64>,
}

/// A typed kinematic joint between an optional parent occurrence (or ground)
/// and a child occurrence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointRecord {
    pub id: String,
    /// `fixed`, `prismatic`, `revolute`, or `path`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub child: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<[f64; 2]>,
}

/// A typed assembly or mechanism constraint coupling joints, occurrences, or features.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConstraintRecord {
    pub id: String,
    /// `gear`, `coincident`, `distance`, `angle`, `parallel`, or `perpendicular`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_a: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_b: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_a: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_b: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlash: Option<f64>,
}

/// A typed mounting interface on an occurrence face with optional opening references.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MountInterfaceRecord {
    pub id: String,
    pub occurrence: String,
    pub face_ref: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opening_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<crate::geometry::FastenerMetadata>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub density_kg_m3: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

fn default_frame_kind() -> String {
    "frame".into()
}
fn is_default_frame_kind(kind: &str) -> bool {
    kind.is_empty() || kind == "frame"
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// `frame` (local CS), `plane`, `axis` or `point`.
    #[serde(
        default = "default_frame_kind",
        skip_serializing_if = "is_default_frame_kind"
    )]
    pub kind: String,
    /// Origin in millimetres, written as parameter expressions.
    #[serde(default)]
    pub origin: Vec<Value>,
    /// Rotation about x, y then z in degrees, written as parameter expressions.
    #[serde(default)]
    pub rotation: Vec<Value>,
    /// Plane normal or axis direction. Empty means the frame Z axis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direction: Vec<Value>,
    /// Signed offset along `direction` applied after projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Value>,
    /// When set, project this frame's origin onto the named plane frame along
    /// that plane's normal (construction projection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_onto: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    /// Project-relative path the user recognizes.
    pub path: String,
    /// Content digest stored in the project's managed asset map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// `step` or `stl`, when the feature needs a specific reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PartLink {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Optional SHA-256 of the linked file bytes at the revision this model
    /// was authored against. A changed source fails closed until relinked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Optional expected content revision (linked document digest or file bytes hash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<PartLink>,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f64; 3]>,
    #[serde(default)]
    pub features: Vec<Feature>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Reference>,
    /// Explicit per-part parameter overrides. An independent occurrence copy or
    /// variant carries its own values and therefore its own part/cache key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameter_overrides: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppressed: bool,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub id: String,
    pub feature: String,
    pub role: String,
    pub expected: ExpectedCount,
    /// Optional typed slot. Older files omit it; when present it must agree
    /// with the role so a body reference can never resolve to a profile or a
    /// measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<ReferenceSlot>,
}

/// Typed reference slots (B04). A slot names what kind of thing a reference
/// points at, independent of the publishing operation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceSlot {
    Body,
    Tool,
    Profile,
    Path,
    Frame,
    Measurement,
    Output,
}

impl ReferenceSlot {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::Tool => "tool",
            Self::Profile => "profile",
            Self::Path => "path",
            Self::Frame => "frame",
            Self::Measurement => "measurement",
            Self::Output => "output",
        }
    }

    /// Slot implied by a role name. Roles published by operations name faces,
    /// edges or bodies; the remaining slots are explicit tool, profile, path,
    /// frame, measurement and generated-output roles.
    pub fn of_role(role: &str) -> Self {
        match role {
            "tool" | "cutter" | "tool_body" => Self::Tool,
            "profile" | "section" | "sketch" | "loop" => Self::Profile,
            "path" | "guide" | "sweep_path" | "rail" => Self::Path,
            "frame" | "plane" | "axis" | "origin" => Self::Frame,
            "measurement" | "measure" | "width" | "height" | "length" | "diameter"
            | "radius" | "thickness" | "volume" | "area" | "mass" | "bound" => Self::Measurement,
            "body" | "side" | "top" | "bottom" | "wall" | "surface" | "inner" | "outer"
            | "floor" | "start" | "end" | "x_min" | "x_max" | "y_min" | "y_max" | "z_min"
            | "z_max" | "counterbore_wall" | "countersink" => Self::Body,
            _ => Self::Output,
        }
    }
}

/// The typed reference-slot table published to clients and schema consumers.
pub fn reference_slots() -> Value {
    json!({
        "slots": ["body", "tool", "profile", "path", "frame", "measurement", "output"],
        "rule": "A reference may declare `slot`; when present it must equal the slot implied by its role. Older files omit `slot` and stay valid.",
        "roles": {
            "body": ["body", "side", "top", "bottom", "wall", "surface", "inner", "outer", "floor", "start", "end", "x_min", "x_max", "y_min", "y_max", "z_min", "z_max"],
            "tool": ["tool", "cutter", "tool_body"],
            "profile": ["profile", "section", "sketch", "loop"],
            "path": ["path", "guide", "sweep_path", "rail"],
            "frame": ["frame", "plane", "axis", "origin"],
            "measurement": ["measurement", "measure", "width", "height", "length", "diameter", "radius", "thickness", "volume", "area", "mass", "bound"],
            "output": "any declared generator output name"
        }
    })
}

/// Multi-body tool consumption and result selection contract (B04). Published as
/// a schema helper so desktop, CLI and MCP describe the same rules; the
/// operation registry remains the authority for parameter names.
pub fn multi_body_contract() -> Value {
    json!({
        "operations": {
            "add": "union the tool body into the target body",
            "cut": "subtract the tool body from the target body",
            "intersect": "keep only the intersection of target and tool",
            "split": "split the target body with the tool and keep the selected result"
        },
        "tool_consumption": {
            "lifetime": "A tool body is an input for one operation. A reusable cutter is defined once in its own part and referenced by role `tool`; it is never consumed destructively.",
            "multi_body": "When a part has several bodies, `consume` names which bodies the operation applies to; `result` selects `new`, `target`, `all` or `largest`.",
            "untouched": "Bodies not named by `consume` pass through unchanged and keep their stable keys."
        },
        "result_selection": ["new", "target", "all", "largest"],
        "frames": "Coordinates are part-local, right-handed and Z-up. Tool placement uses the same local frame as the target part.",
        "units": {"length": "mm", "angle": "deg", "scalar": "unitless"},
        "example": {
            "name": "reusable cutter",
            "cutter_part": {"id": "part:cutter", "features": [{"id": "feat:profile", "kind": "cylinder", "params": {"diameter": 8, "height": 30}}]},
            "use": {"kind": "hole", "operation": "cut", "params": {"diameter": 8, "at": [20, 20]}},
            "reference": {"id": "ref:cutter", "feature": "feat:hole", "role": "tool", "slot": "tool", "expected": "one"}
        }
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedCount {
    One,
    Optional,
    Many,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OccurrencePattern {
    Linear {
        count: Value,
        step: Vec<Value>,
    },
    Circular {
        count: Value,
        angle: Value,
        center: Vec<Value>,
        #[serde(default = "default_axis")]
        axis: String,
    },
}
fn default_axis() -> String {
    "z".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OccurrenceMirror {
    #[serde(default = "default_axis")]
    pub plane: String,
    #[serde(default = "default_zero")]
    pub offset: Value,
}
fn default_zero() -> Value {
    json!(0.0)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlacementOverride {
    pub position: [f64; 3],
    pub rotation: [f64; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Occurrence {
    /// Replacement poses in the source component's parent coordinates.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub placements: BTreeMap<String, PlacementOverride>,
    pub id: String,
    pub name: String,
    pub part: String,
    /// Parent occurrence this instance is placed in. Pose is local to the parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<OccurrencePattern>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<OccurrenceMirror>,
    #[serde(default)]
    pub position: Vec<Value>,
    #[serde(default)]
    pub rotation: Vec<Value>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f64; 3]>,
    /// Explicit fastener record for requirements; labels never imply dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<crate::geometry::FastenerMetadata>,
}
fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub id: String,
    pub occurrences: Vec<String>,
    #[serde(default)]
    pub formats: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResolvedParameter {
    pub value: f64,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlanFeature {
    pub id: String,
    pub kind: String,
    pub operation: String,
    pub params: Value,
    pub suppressed: bool,
    pub version: u32,
    /// Present when this feature was produced by a procedural generator.
    /// Carries stable keys, owning feature, source location and revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<GeneratedFeatureInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlanReference {
    pub id: String,
    pub feature: String,
    pub role: String,
    pub expected: ExpectedCount,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlanPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub key: String,
    pub density_kg_m3: f64,
    pub color: Option<[f64; 3]>,
    pub features: Vec<PlanFeature>,
    pub references: Vec<PlanReference>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlanOccurrence {
    pub id: String,
    pub name: String,
    pub part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Translation in millimetres; mesh geometry remains in part coordinates.
    pub position: [f64; 3],
    /// Rotation about x, y then z in degrees.
    pub rotation: [f64; 3],
    /// Rotation of the occurrence's named frame, applied before `rotation`.
    pub frame_rotation: [f64; 3],
    /// Reflection plane (`x`, `y` or `z`) applied before pose.
    pub mirror: Option<String>,
    pub visible: bool,
    pub color: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<crate::geometry::FastenerMetadata>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub plan_version: u32,
    pub kernel: String,
    pub units: String,
    pub document_digest: String,
    pub parameters: BTreeMap<String, Value>,
    pub parts: Vec<PlanPart>,
    pub occurrences: Vec<PlanOccurrence>,
    pub outputs: Vec<Output>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joints: Vec<JointRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<ConstraintRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<MountInterfaceRecord>,
    /// Assembly solver report (residuals, DOF, redundancy, conflicts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assembly: Option<Value>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub key: String,
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Compiled {
    pub source_placements: BTreeMap<String, Vec<Value>>,
    pub digest: String,
    pub parameters: BTreeMap<String, ResolvedParameter>,
    pub plan: Plan,
    pub nodes: Vec<Node>,
    pub reverse: BTreeMap<String, Vec<String>>,
}

/// What must be invalidated between two compiled graphs. A pose-only occurrence
/// edit does not dirty solid construction; an appearance or annotation edit is
/// kept separate from geometry. Mesh quality and requirements follow geometry
/// unless only pose or appearance changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invalidation {
    pub geometry: bool,
    pub pose: bool,
    pub appearance: bool,
    pub annotations: bool,
    pub mesh_quality: bool,
    pub requirements: bool,
    pub changed: BTreeSet<String>,
    pub dependents: BTreeSet<String>,
}

impl Compiled {
    pub fn node_key(&self, id: &str) -> Option<&str> {
        self.nodes
            .iter()
            .find(|node| node.id == id)
            .map(|node| node.key.as_str())
    }

    /// Compare normalized node keys and propagate to reverse dependents.
    pub fn invalidation_from(&self, previous: &Compiled) -> Invalidation {
        let mut result = Invalidation::default();
        let ids = self
            .nodes
            .iter()
            .map(|node| node.id.as_str())
            .chain(previous.nodes.iter().map(|node| node.id.as_str()))
            .collect::<BTreeSet<_>>();
        for id in ids {
            let before = previous.node_key(id);
            let after = self.node_key(id);
            if before == after {
                continue;
            }
            result.changed.insert(id.to_owned());
            if let Some(node) = self.nodes.iter().find(|node| node.id == id)
                && matches!(node.kind.as_str(), "parameter" | "feature" | "part")
            {
                result.geometry = true;
            }
            if id.starts_with("occurrence:") {
                result.pose = true;
            }
            if id.starts_with("annotation:")
                || id.starts_with("frame:")
                || id.starts_with("mate:")
                || id.starts_with("constraint:")
                || id.starts_with("mount:")
            {
                result.annotations = true;
            }
            if id.starts_with("joint:") {
                result.pose = true;
            }
            if id.starts_with("reference:") {
                result.geometry = true;
            }
        }
        let mut frontier: Vec<String> = result.changed.iter().cloned().collect();
        let mut seen = result.changed.clone();
        while let Some(id) = frontier.pop() {
            for source in [&self.reverse, &previous.reverse] {
                let Some(dependents) = source.get(&id) else {
                    continue;
                };
                for dependent in dependents {
                    if !seen.insert(dependent.clone()) {
                        continue;
                    }
                    if self.node_key(dependent) == previous.node_key(dependent)
                        && self.node_key(dependent).is_some()
                    {
                        continue;
                    }
                    result.dependents.insert(dependent.clone());
                    frontier.push(dependent.clone());
                }
            }
        }
        for (current, prior) in self.plan.parts.iter().zip(previous.plan.parts.iter()) {
            if current.color != prior.color
                || current.name != prior.name
                || current.density_kg_m3 != prior.density_kg_m3
            {
                result.appearance = true;
                break;
            }
        }
        if result.geometry {
            result.mesh_quality = true;
            result.requirements = true;
            // Geometry changes may also move every occurrence's derived buffers,
            // but they are not the reason the solid is rebuilt.
            result.pose |= result
                .dependents
                .iter()
                .any(|id| id.starts_with("occurrence:"));
        }
        if result.pose {
            result.requirements = true;
        }
        result
    }
}


pub fn canonical_sort(nodes: &[Node]) -> Result<Vec<String>> {
    let mut dependencies: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for node in nodes {
        dependencies.insert(
            node.id.as_str(),
            node.dependencies.iter().map(String::as_str).collect(),
        );
    }
    let mut remaining: BTreeSet<&str> = dependencies.keys().copied().collect();
    let mut ordered = Vec::new();
    while !remaining.is_empty() {
        let ready = remaining
            .iter()
            .find(|id| {
                dependencies
                    .get(**id)
                    .is_none_or(|deps| deps.is_disjoint(&remaining))
            })
            .copied();
        let Some(ready) = ready else {
            let path = cycle_path(&dependencies).unwrap_or_else(|| {
                remaining
                    .iter()
                    .take(8)
                    .map(|id| (*id).to_owned())
                    .collect::<Vec<_>>()
            });
            return Err(invalid(
                "DEPENDENCY_CYCLE",
                format!("The model graph contains a cycle: {}", path.join(" -> ")),
            )
            .with_details(json!({"cycle":path})));
        };
        remaining.remove(ready);
        ordered.push(ready.to_owned());
    }
    Ok(ordered)
}

/// Find one concrete cycle in a dependency graph, including the closing edge.
fn cycle_path(dependencies: &BTreeMap<&str, BTreeSet<&str>>) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Visiting,
        Done,
    }
    fn visit(
        node: &str,
        dependencies: &BTreeMap<&str, BTreeSet<&str>>,
        state: &mut BTreeMap<String, State>,
        stack: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        match state.get(node).copied().unwrap_or(State::New) {
            State::Done => return None,
            State::Visiting => {
                let at = stack.iter().position(|item| item == node)?;
                let mut path = stack[at..].to_vec();
                path.push(node.to_owned());
                return Some(path);
            }
            State::New => {}
        }
        state.insert(node.to_owned(), State::Visiting);
        stack.push(node.to_owned());
        if let Some(children) = dependencies.get(node) {
            for child in children {
                if let Some(path) = visit(child, dependencies, state, stack) {
                    return Some(path);
                }
            }
        }
        stack.pop();
        state.insert(node.to_owned(), State::Done);
        None
    }
    let mut state = BTreeMap::new();
    let mut stack = Vec::new();
    for node in dependencies.keys() {
        if state.get(*node).copied() != Some(State::Done)
            && let Some(path) = visit(node, dependencies, &mut state, &mut stack)
        {
            return Some(path);
        }
    }
    // A self-loop is a cycle of length one; report it explicitly.
    for (node, children) in dependencies {
        if children.contains(node) {
            return Some(vec![(*node).to_owned(), (*node).to_owned()]);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Version negotiation, independent per component (B02)
// ---------------------------------------------------------------------------

/// Worker protocol identifier pinned with the kernel.
pub const WORKER_PROTOCOL: &str = crate::native::PROTOCOL;

/// Support verdict for one independently versioned component.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VersionSupport {
    /// Current version.
    Current,
    /// Known older version, still readable (upgraded in memory, never on disk).
    Older,
    /// Newer than this app: readable read-only with the original bytes intact.
    Future,
    /// Not a version this app can interpret at all.
    Unsupported,
}

/// Negotiation verdict for one component. Document, operation, generator API
/// and worker protocol versions are negotiated independently so a future
/// document never forces an operation or API upgrade.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VersionVerdict {
    pub component: String,
    pub found: String,
    pub supported: String,
    pub support: VersionSupport,
    pub read_only: bool,
}

fn numeric_verdict(component: &str, found: u32, supported: u32, lowest: u32) -> VersionVerdict {
    let support = if found == supported {
        VersionSupport::Current
    } else if found < supported && found >= lowest {
        VersionSupport::Older
    } else if found > supported {
        VersionSupport::Future
    } else {
        VersionSupport::Unsupported
    };
    VersionVerdict {
        component: component.to_owned(),
        found: found.to_string(),
        supported: supported.to_string(),
        support,
        read_only: support == VersionSupport::Future,
    }
}

/// Document version negotiation. Version 0 is an early scratch envelope that is
/// upgraded in memory; a newer version opens read-only.
pub fn document_version(found: u32) -> VersionVerdict {
    let mut verdict = numeric_verdict("document", found, VERSION, 0);
    if found == 0 {
        verdict.support = VersionSupport::Older;
        verdict.read_only = false;
    }
    verdict
}

/// Operation version negotiation.
pub fn operation_version(found: u32) -> VersionVerdict {
    numeric_verdict("operation", found, crate::native::registry::OP_VERSION, 1)
}

/// Generator JavaScript API version negotiation.
pub fn generator_api_version(found: u32) -> VersionVerdict {
    numeric_verdict(
        "generator_api",
        found,
        crate::native::generator::GENERATOR_API_VERSION,
        1,
    )
}

/// Worker protocol negotiation (`cadpad-native-<n>`).
pub fn worker_protocol_version(found: &str) -> VersionVerdict {
    let supported = WORKER_PROTOCOL;
    let number = |text: &str| {
        text.strip_prefix("cadpad-native-")
            .and_then(|rest| rest.parse::<u32>().ok())
    };
    let support = match (number(found), number(supported)) {
        (Some(found), Some(current)) if found == current => VersionSupport::Current,
        (Some(found), Some(current)) if found < current => VersionSupport::Older,
        (Some(found), Some(current)) if found > current => VersionSupport::Future,
        _ => VersionSupport::Unsupported,
    };
    VersionVerdict {
        component: "worker_protocol".into(),
        found: found.to_owned(),
        supported: supported.to_owned(),
        support,
        read_only: support == VersionSupport::Future,
    }
}

/// Full independent version report across the four components.
pub fn version_report(
    document: u32,
    operation: u32,
    generator_api: u32,
    worker_protocol: &str,
) -> Vec<VersionVerdict> {
    vec![
        document_version(document),
        operation_version(operation),
        generator_api_version(generator_api),
        worker_protocol_version(worker_protocol),
    ]
}

// ---------------------------------------------------------------------------
// Read-only view of unsupported future documents (B02)
// ---------------------------------------------------------------------------

/// A future document opened for reading only. The original bytes are preserved
/// intact and never upgraded, rewritten or re-serialized.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReadOnlyDocument {
    pub schema: String,
    pub version: u32,
    pub supported: u32,
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub message: String,
    /// Original file bytes, byte for byte.
    pub bytes: Vec<u8>,
}

impl ReadOnlyDocument {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Digest of the original bytes, for display and identity only.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&self.bytes))
    }
}

/// Result of opening model bytes: an editable document, or a read-only view of
/// a newer file whose bytes stay untouched.
#[derive(Clone, Debug)]
pub enum OpenDocument {
    Editable(Box<Document>),
    ReadOnly(Box<ReadOnlyDocument>),
}

impl OpenDocument {
    pub fn document(&self) -> Option<&Document> {
        match self {
            Self::Editable(document) => Some(document),
            Self::ReadOnly(_) => None,
        }
    }
    pub fn read_only(&self) -> Option<&ReadOnlyDocument> {
        match self {
            Self::Editable(_) => None,
            Self::ReadOnly(view) => Some(view),
        }
    }
    pub fn is_editable(&self) -> bool {
        matches!(self, Self::Editable(_))
    }
}

/// Open model bytes without upgrading or rewriting them. Sanity errors (not
/// JSON, Python source, oversized, wrong schema) still fail; a document whose
/// version or schema is newer than this app opens read-only instead of failing.
pub fn open_document(bytes: &[u8]) -> Result<OpenDocument> {
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(invalid(
            "INVALID_DOCUMENT",
            format!("Native document exceeds {MAX_DOCUMENT_BYTES} bytes"),
        ));
    }
    if looks_like_python(bytes) {
        return Err(Error::domain(
            "LEGACY_PYTHON_MODEL",
            "This file is a Python CadQuery model. Open it as a legacy project; Cadpad will not replace it with an empty native document.",
        ));
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|error| {
        invalid(
            "INVALID_DOCUMENT",
            format!("Native document is not valid JSON: {error}"),
        )
    })?;
    let Some(object) = value.as_object() else {
        return Err(invalid(
            "INVALID_DOCUMENT",
            "Native document must be a JSON object",
        ));
    };
    let schema = object
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let version = object.get("version").and_then(Value::as_u64).unwrap_or(0) as u32;
    let future_schema = schema != SCHEMA
        && schema
            .strip_prefix("cadpad.native/")
            .and_then(|rest| rest.parse::<u32>().ok())
            .is_some_and(|major| major > VERSION);
    if version > VERSION || future_schema {
        return Ok(OpenDocument::ReadOnly(Box::new(ReadOnlyDocument {
            schema,
            version,
            supported: VERSION,
            read_only: true,
            name: object
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: format!(
                "This model was saved by a newer Cadpad (version {version}); it opens read-only and is never rewritten"
            ),
            bytes: bytes.to_vec(),
        })));
    }
    Ok(OpenDocument::Editable(Box::new(Document::from_value(value)?)))
}

/// Dependency report over the compiled graph: every node with its edges, plus
/// a concrete cycle path when the graph cannot be ordered. Missing edges are
/// reported by compile with the referencing feature named.
pub fn dependency_graph(document: &Document, sources: &BTreeMap<String, String>) -> Result<Value> {
    let compiled = document.compile_with_sources(sources)?;
    let ordered = canonical_sort(&compiled.nodes)?;
    Ok(json!({
        "digest": compiled.digest,
        "order": ordered,
        "nodes": compiled.nodes.iter().map(|node| json!({
            "id": node.id,
            "kind": node.kind,
            "dependencies": node.dependencies,
        })).collect::<Vec<_>>(),
        "dependents": compiled.reverse,
        "kinds": compiled.nodes.iter().map(|node| node.kind.as_str()).collect::<BTreeSet<_>>(),
    }))
}

#[cfg(test)]
pub mod tests_support {
    use super::*;
    pub fn plate() -> Document {
        Document::from_value(plate_value()).unwrap()
    }
    pub fn plate_value() -> Value {
        super::tests::plate_value()
    }
}


#[cfg(test)]
mod tests;
