//! Agent-facing project context. Portable source retains its exact JSON field
//! presence while remaining validated and described by the underlying Rust type.
use crate::{JobKind, JobState, annotations, geometry, kinematics, motion, playback, tools};
use schemars::{JsonSchema, Schema, SchemaGenerator, generate::SchemaSettings};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use serde_json::Value;
use std::{borrow::Cow, collections::BTreeMap, marker::PhantomData};

pub(crate) fn validate_publication(model: &Value) -> crate::Result<()> {
    Model::deserialize(model).map_err(|error| {
        crate::Error::domain(
            "INVALID_GEOMETRY",
            format!("Publication metadata does not match the project contract: {error}"),
        )
    })?;
    // Agent replies replace the map with a count, but a stored model needs it.
    if model["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|part| !part["features"].is_object())
    {
        return Err(crate::Error::domain(
            "INVALID_GEOMETRY",
            "Publication metadata does not match the project contract: missing field `features`",
        ));
    }
    Ok(())
}

/// A validated JSON representation of T, not a normalized reserialization of T.
/// For example, `{}` is valid mechanism source and must stay `{}` on a read.
pub struct Source<T> {
    value: Value,
    marker: PhantomData<T>,
}
impl<'de, T: DeserializeOwned> Deserialize<'de> for Source<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        T::deserialize(&value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            value,
            marker: PhantomData,
        })
    }
}
impl<T> Serialize for Source<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}
impl<T: JsonSchema> JsonSchema for Source<T> {
    fn schema_name() -> Cow<'static, str> {
        format!("Source_{}", T::schema_name()).into()
    }
    fn schema_id() -> Cow<'static, str> {
        format!("cadpad::Source<{}>", T::schema_id()).into()
    }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        // Source is emitted as originally accepted: serde defaults stay optional.
        // Generate with deserialize settings and merge its $defs into the outer
        // generator under a Deser_ namespace so shared subschemas are not
        // duplicated inline and cannot collide with outer serialize defs.
        let mut schema = SchemaSettings::draft2020_12()
            .for_deserialize()
            .into_generator()
            .into_root_schema_for::<T>();
        schema.remove("$schema");
        let mut value = serde_json::to_value(&schema).expect("source schema serialization");
        if let Some(Value::Object(defs)) = value.as_object_mut().and_then(|o| o.remove("$defs")) {
            let scope = Self::schema_name();
            let mut rename: BTreeMap<String, String> = defs
                .keys()
                .map(|k| (k.clone(), format!("Deser_{k}")))
                .collect();
            let rewrite_all =
                |mapping: &BTreeMap<String, String>, defs: &serde_json::Map<String, Value>| {
                    defs.iter()
                        .map(|(k, v)| {
                            let mut v = v.clone();
                            rewrite_refs(&mut v, mapping);
                            (k.clone(), v)
                        })
                        .collect::<BTreeMap<String, Value>>()
                };
            let mut rewritten = rewrite_all(&rename, &defs);
            let mut changed = false;
            for (orig, candidate) in &rewritten {
                let target = &rename[orig];
                if let Some(existing) = generator.definitions().get(target)
                    && existing != candidate
                {
                    rename.insert(orig.clone(), format!("Deser_{scope}_{orig}"));
                    changed = true;
                }
            }
            if changed {
                rewritten = rewrite_all(&rename, &defs);
            }
            rewrite_refs(&mut value, &rename);
            let out_defs = generator.definitions_mut();
            for (orig, def) in rewritten {
                out_defs.entry(rename[&orig].clone()).or_insert(def);
            }
        }
        serde_json::from_value(value).expect("source schema value")
    }
}

fn rewrite_refs(value: &mut Value, rename: &BTreeMap<String, String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get_mut("$ref")
                && let Some(name) = r.strip_prefix("#/$defs/")
                && let Some(new_name) = rename.get(name)
            {
                *r = format!("#/$defs/{new_name}");
            }
            for v in map.values_mut() {
                rewrite_refs(v, rename);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_refs(item, rename);
            }
        }
        _ => {}
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceListing {
    /// Open workspaces, the one focused in Cadpad first, then by project name.
    pub workspaces: Vec<WorkspaceSummary>,
    pub protocol_version: u32,
    pub tools: Vec<String>,
}
/// One listed workspace: enough to pick the right one without opening each.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceSummary {
    pub workspace_id: String,
    /// Project folder name, or the workspace title when it has no folder.
    pub name: String,
    /// Absolute project folder, when the workspace is bound to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_directory: Option<String>,
    /// Set on a model view: the project workspace this single model file belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_parent: Option<String>,
    /// Set on a model view: the project-relative model file it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_point: Option<String>,
    /// True for the workspace currently focused in Cadpad.
    pub focused: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ParameterValue {
    Number(f64),
    Published(Parameter),
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Parameter {
    pub value: f64,
    pub unit: String,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub description: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Part {
    pub id: String,
    pub instance_id: String,
    pub name: String,
    pub position: [f64; 3],
    pub bounds: geometry::Bounds,
    pub volume: Option<f64>,
    pub area: f64,
    pub shape_kind: String,
    pub face_count: u64,
    pub edge_count: u64,
    /// Face lists in the stored model only; agent replies carry `feature_count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub features: Option<BTreeMap<String, Vec<String>>>,
    /// Published features on this part; list them with `list_feature_faces`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_count: Option<usize>,
    pub accuracy: geometry::Accuracy,
    pub units: geometry::Units,
    // Legacy revisions can lack a verified fingerprint and report display_error.
    pub geometry_fingerprint: Option<geometry::Fingerprint>,
    pub dimensions: Vec<geometry::OverallDimension>,
    pub mass_kg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<geometry::SourceLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<geometry::FastenerMetadata>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionKind {
    Distance,
    Angle,
    Overall,
    Radius,
    Diameter,
    Published,
    GeometryCircle,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionStatus {
    Resolved,
    Broken,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum DimensionUnit {
    #[serde(rename = "mm")]
    Millimetres,
    #[serde(rename = "rad")]
    Radians,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct DimensionError {
    pub code: String,
    pub message: String,
}
/// Publication, automatic, resolved and broken records share this typed vocabulary.
/// Missing measurements on broken records remain missing in Source<Model>.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Dimension {
    pub id: String,
    pub label: String,
    pub kind: DimensionKind,
    pub parameter: Option<String>,
    pub unit: DimensionUnit,
    pub part: Option<String>,
    pub end_part: Option<String>,
    pub vertex_part: Option<String>,
    pub start: Option<[f64; 3]>,
    pub end: Option<[f64; 3]>,
    pub vertex: Option<[f64; 3]>,
    pub value: Option<f64>,
    pub saved_id: Option<String>,
    pub definition: Option<annotations::Definition>,
    pub format: Option<annotations::Format>,
    pub label_offset: Option<[f64; 2]>,
    pub status: Option<DimensionStatus>,
    pub accuracy: Option<geometry::Accuracy>,
    pub error: Option<DimensionError>,
    pub automatic: Option<bool>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverageMethod {
    BrepBooleanCoverage,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Coverage {
    pub method: CoverageMethod,
    pub covered_instances: Vec<String>,
    pub kernel_tolerance_mm: f64,
    pub bounds_padding_mm: f64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Model {
    pub parts: Vec<Part>,
    pub parameters: Option<BTreeMap<String, Parameter>>,
    pub annotations: Option<Vec<Dimension>>,
    pub units: Option<geometry::Units>,
    pub revision: Option<String>,
    pub dependencies: Option<BTreeMap<String, String>>,
    pub collision_validation: Option<Coverage>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Diagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Activity {
    pub kind: JobKind,
    pub id: String,
    /// One id from Explorer open through build, publication and first pick.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    pub draft_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub actor: String,
    pub state: JobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resulting_revision: Option<String>,
    pub diagnostics: Diagnostics,
    pub created_at: u64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ModelEntry {
    pub entry: String,
    pub builder: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Project {
    pub workspace_id: String,
    pub revision: String,
    pub display_generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_error: Option<Source<tools::ToolFailure>>,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Source<BTreeMap<String, ParameterValue>>>,
    pub entry_point: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_entry: Option<ModelEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Source<Model>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 20))]
    pub activity: Option<Vec<Activity>>,
    pub total_jobs: usize,
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Source<Vec<annotations::Annotation>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanism: Option<Source<kinematics::Definition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<motion::Snapshot>,
    pub external_tracking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<Vec<playback::Metadata>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_revision: Option<String>,
    pub unsaved_changes: bool,
    pub dirty: bool,
    /// How the open STL stands with the builder it was exported from. Present
    /// only while a standalone STL is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder_status: Option<crate::mesh_reconcile::BuilderStatus>,
    /// Exportable project models and visible `.cadpad` parts; populated only when `sections` includes `"catalog"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<Vec<crate::project_entry::ProjectModelEntry>>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Reply {
    Listing(WorkspaceListing),
    Project(Box<Project>),
}

#[cfg(test)]
mod fastener_contract_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_part_round_trip_preserves_fastener_metadata() {
        let value = json!({
            "id": "part-id", "instance_id": "bolt", "name": "bolt", "position": [0,0,0],
            "bounds": {"min": [0,0,0], "max": [1,1,1], "size": [1,1,1]},
            "volume": 1.0, "area": 6.0, "shape_kind": "Solid", "face_count": 6,
            "edge_count": 12, "features": {}, "accuracy": "exact", "units": "mm",
            "geometry_fingerprint": {"format": "brep", "sha256": "hash"},
            "dimensions": [], "fastener": {"kind": "bolt", "size": "M8", "length": 20.0, "mates": ["plate"]}
        });
        let part: Part = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(part).unwrap()["fastener"],
            value["fastener"]
        );
    }
}
