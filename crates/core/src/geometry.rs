//! Exact geometry result contracts shared by the native dispatcher and agents.
//! Display meshes and collision proxies have separate accuracy contracts.
use crate::{annotations, collision, kinematics, tools};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Units {
    #[serde(rename = "mm")]
    Millimetres,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Accuracy {
    Exact,
    Mesh,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ExactContext {
    pub revision: String,
    pub pose_version: u64,
    pub accuracy: Accuracy,
    pub units: Units,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SelectedPart {
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceLocation>,
    pub bounds: Bounds,
    pub volume: Option<f64>,
    /// Published features on this part; list them with `list_feature_faces`.
    pub feature_count: usize,
    pub units: Units,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SelectionReply {
    pub workspace_id: String,
    pub revision: String,
    pub entities: Vec<tools::Entity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_names: Option<HistorySelection>,
    pub parts: Vec<SelectedPart>,
    pub expired: bool,
    pub pose_version: u64,
    pub joint_states: Vec<kinematics::JointState>,
    pub units: Units,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct HistoryReference {
    pub name: String,
    pub entity_kind: String,
    pub exact_hash: String,
    pub count: u64,
    pub set_hash: String,
    pub positional: bool,
    pub basis: String,
    /// The operation call that created the entity, then up to four callers;
    /// project-relative files, innermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source: Vec<HistorySource>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct HistorySource {
    pub file: String,
    pub line: u64,
    pub function: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SelectedHistory {
    pub reference: tools::Entity,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_reference: Option<annotations::GeometryRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub references: Vec<HistoryReference>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct HistorySelection {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub entities: Vec<SelectedHistory>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateSpace {
    PartLocal,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Fingerprint {
    pub format: String,
    pub sha256: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OverallKind {
    Overall,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct OverallDimension {
    pub id: String,
    pub kind: OverallKind,
    pub axis: annotations::Axis,
    pub value: f64,
    pub unit: Units,
}
/// Project-relative Python file and line of the `show()` call that published a part.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct SourceLocation {
    pub file: String,
    pub line: u64,
}
/// Explicit fastener properties published by the source model. Dimensions are
/// metadata supplied by the author; size labels never imply standard values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FastenerMetadata {
    pub kind: String,
    pub size: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mates: Option<Vec<String>>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct PartProperties {
    pub id: String,
    pub instance_id: String,
    pub name: String,
    pub position: [f64; 3],
    pub volume: Option<f64>,
    pub area: f64,
    pub shape_kind: String,
    pub face_count: u64,
    pub edge_count: u64,
    pub features: BTreeMap<String, Vec<String>>,
    /// Entity kind, counts and selection hash per named feature.
    #[serde(default)]
    pub feature_kinds: BTreeMap<String, FeatureKind>,
    pub accuracy: Accuracy,
    pub units: Units,
    pub geometry_fingerprint: Fingerprint,
    pub dimensions: Vec<OverallDimension>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mass_kg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceLocation>,
    /// Project function whose `show()` published this part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder_function: Option<String>,
    /// Explicit fastener metadata, when supplied to `show()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastener: Option<FastenerMetadata>,
    /// STL validation report carried by a published mesh part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<serde_json::Value>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FeatureKind {
    /// `face`, `edge` or `mixed`.
    pub entity: String,
    pub count: u64,
    pub faces: u64,
    pub edges: u64,
    /// Identifies the selection within this exact geometry.
    pub hash: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GeometryCenter {
    GeometryCenter {
        instance_id: String,
        entity: annotations::GeometryRef,
    },
    LocalPoint {
        instance_id: String,
        point: [f64; 3],
    },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GeometryCircle {
    GeometryCircle {
        instance_id: String,
        entity: annotations::GeometryRef,
        measure: annotations::CircleMeasure,
    },
}
/// A cylinder fitted to the triangles next to a flat mesh face.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FittedRound {
    pub axis_point: [f64; 3],
    pub axis_direction: [f64; 3],
    pub radius_mm: f64,
    pub fit_error_mm: f64,
    pub axial_min_mm: f64,
    pub axial_max_mm: f64,
}
/// A planar mesh patch that cuts a round section, measured in millimetres.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MeshSection {
    pub axis: [f64; 3],
    pub axis_point: [f64; 3],
    pub normal: [f64; 3],
    pub axial_min_mm: f64,
    pub axial_max_mm: f64,
    /// Furthest vertex of the section along `normal`, measured from `axis_point`.
    pub extent_mm: f64,
    pub plane_offset_mm: f64,
    pub crest_radius_mm: f64,
    /// The patch runs the whole round section, rather than a short flat on a longer one.
    pub spans_section: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FaceProperties {
    pub surface_type: String,
    pub area: f64,
    pub anchor: GeometryCenter,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circular_definition: Option<GeometryCircle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_normal: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// How far selected vertices leave the fitted plane. Present for mesh faces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planarity_error_mm: Option<f64>,
    /// What the mesh face is, measured from the triangles. Present for mesh faces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    /// Set when the face is a planar cut through a round section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<MeshSection>,
    /// Cylinder neighboring a flat mesh face, when one fits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fitted_round: Option<FittedRound>,
    /// How many of a mesh face's triangles are folded over themselves: coplanar,
    /// opposite-facing and overlapping another triangle. Present when nonzero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folded_triangles: Option<usize>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct EdgeProperties {
    pub curve_type: String,
    pub length: f64,
    pub anchor: GeometryCenter,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circular_definition: Option<GeometryCircle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// What the mesh edge is and how far it extends along the model axes.
    /// Present for mesh edges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntityProperties {
    Part(PartProperties),
    Face(FaceProperties),
    Edge(EdgeProperties),
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct InspectedEntity {
    pub reference: tools::Entity,
    pub bounds: Bounds,
    pub center: [f64; 3],
    pub coordinate_space: CoordinateSpace,
    pub world_bounds: Bounds,
    pub world_center: [f64; 3],
    pub semantic_labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_references: Option<Vec<HistoryReference>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_references_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_references_reason: Option<String>,
    #[serde(flatten)]
    pub properties: EntityProperties,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ExactPair {
    pub instances: [String; 2],
    pub distance_mm: f64,
    /// Null when the parts overlap but the shared volume could not be computed.
    pub intersection_volume_mm3: Option<f64>,
    pub interfering: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct InterferenceData {
    pub pairs: Vec<ExactPair>,
    /// Number of non-interfering pairs omitted when `only_interfering` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_count: Option<usize>,
    pub kernel_tolerance_mm: f64,
    /// Largest error of a distance measured on curved surfaces.
    pub distance_tolerance_mm: f64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ExactInterference {
    #[serde(flatten)]
    pub context: ExactContext,
    #[serde(flatten)]
    pub data: InterferenceData,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum InspectionData {
    // Measurements also list their entities, so they are matched first.
    Distance {
        distance: f64,
        /// Closest point on each entity, when known.
        #[serde(default)]
        points: Vec<[f64; 3]>,
    },
    Overlap {
        interferes: bool,
        /// Null when the parts overlap but the volume could not be computed.
        overlap_volume: Option<f64>,
    },
    Interference(InterferenceData),
    Entities { entities: Vec<InspectedEntity> },
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct InspectionReply {
    #[serde(flatten)]
    pub context: ExactContext,
    #[serde(flatten)]
    pub data: InspectionData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_names: Option<HistoryTraceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_context: Option<LocalGeometryContext>,
    /// How the open standalone STL stands with the builder it was exported from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder_status: Option<crate::mesh_reconcile::BuilderStatus>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct LocalGeometryContext {
    /// Picks retain the input selection order, including picks the worker did not resolve.
    pub picks: Vec<LocalGeometryPick>,
    pub relationships: Vec<LocalGeometryRelationship>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct LocalGeometryPick {
    pub reference: tools::Entity,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_normal: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<MeshSection>,
    /// Neighboring cylinder when this pick is a flat that interrupts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fitted_round: Option<FittedRound>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjacent_faces: Vec<FaceAdjacency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjacency_note: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FaceAdjacency {
    pub face_id: String,
    pub shared_edge_count: usize,
    pub shared_boundary_length_mm: f64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct LocalGeometryRelationship {
    pub picks: [usize; 2],
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_separation_mm: Option<f64>,
}

/// `Some((a_is_riser, step_mm))` when one face is a thin step standing on the other.
/// The step has any height, and the face it meets is much wider along the step's normal
/// (at least four times the step), so the proportion decides, not a distance.
pub(crate) fn riser_step(
    normal_a: [f64; 3],
    bounds_a: &Bounds,
    normal_b: [f64; 3],
    bounds_b: &Bounds,
) -> Option<(bool, f64)> {
    let dot = normal_a
        .iter()
        .zip(normal_b)
        .map(|(left, right)| left * right)
        .sum::<f64>();
    if dot.abs() > 0.25 {
        return None;
    }
    let extent = |bounds: &Bounds, normal: [f64; 3]| {
        bounds
            .size
            .iter()
            .zip(normal)
            .map(|(size, component)| (size * component).abs())
            .sum::<f64>()
    };
    let along_b = extent(bounds_a, normal_b);
    let along_a = extent(bounds_b, normal_a);
    let (a_is_riser, height, plane_extent) = if along_b < along_a {
        (true, along_b, along_a)
    } else {
        (false, along_a, along_b)
    };
    (height >= 0.01 && plane_extent >= height * 4.0)
        .then_some((a_is_riser, (height * 1000.0).round() / 1000.0))
}

pub(crate) fn local_context(
    requested: &[tools::Entity],
    reply: &InspectionReply,
) -> LocalGeometryContext {
    let entities = match &reply.data {
        InspectionData::Entities { entities } => entities.as_slice(),
        _ => &[],
    };
    let picks: Vec<_> = requested
        .iter()
        .map(|reference| {
            let found = entities.iter().find(|entity| {
                entity.reference.revision == reference.revision
                    && entity.reference.instance_id == reference.instance_id
                    && entity.reference.entity_id == reference.entity_id
            });
            let (surface_type, normal, world_normal, reading, section, fitted_round, bounds) =
                match found {
                    Some(entity) => match &entity.properties {
                        EntityProperties::Face(face) => (
                            Some(face.surface_type.clone()),
                            face.normal,
                            face.world_normal,
                            face.reading.clone(),
                            face.section.clone(),
                            face.fitted_round.clone(),
                            Some(entity.world_bounds.clone()),
                        ),
                        _ => (
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            Some(entity.world_bounds.clone()),
                        ),
                    },
                    None => (None, None, None, None, None, None, None),
                };
            LocalGeometryPick {
                reference: reference.clone(),
                status: if found.is_some() {
                    "resolved"
                } else {
                    "unresolved"
                }
                .into(),
                surface_type,
                normal,
                world_normal,
                reading,
                section,
                fitted_round,
                bounds,
                adjacent_faces: Vec::new(),
                adjacency_note: None,
            }
        })
        .collect();
    let mut relationships = Vec::new();
    for left in 0..picks.len() {
        for right in left + 1..picks.len() {
            let (Some(a), Some(b)) = (picks[left].world_normal, picks[right].world_normal) else {
                continue;
            };
            let alignment = a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
            if alignment.abs() < 0.999 {
                continue;
            }
            let (Some(a_entity), Some(b_entity)) = (
                entities.iter().find(|e| {
                    e.reference.entity_id == picks[left].reference.entity_id
                        && e.reference.instance_id == picks[left].reference.instance_id
                }),
                entities.iter().find(|e| {
                    e.reference.entity_id == picks[right].reference.entity_id
                        && e.reference.instance_id == picks[right].reference.instance_id
                }),
            ) else {
                continue;
            };
            if a_entity.reference.instance_id != b_entity.reference.instance_id {
                continue;
            }
            let delta = (0..3)
                .map(|i| (b_entity.world_center[i] - a_entity.world_center[i]) * a[i])
                .sum::<f64>();
            relationships.push(LocalGeometryRelationship {
                picks: [left, right],
                kind: "parallel_planes".into(),
                signed_separation_mm: Some((delta * 1000.0).round() / 1000.0),
            });
        }
    }
    for left in 0..picks.len() {
        for right in left + 1..picks.len() {
            if picks[left].reference.instance_id != picks[right].reference.instance_id {
                continue;
            }
            let (Some(normal_a), Some(normal_b), Some(bounds_a), Some(bounds_b)) = (
                picks[left].world_normal,
                picks[right].world_normal,
                picks[left].bounds.as_ref(),
                picks[right].bounds.as_ref(),
            ) else {
                continue;
            };
            let Some((a_is_riser, height)) = riser_step(normal_a, bounds_a, normal_b, bounds_b)
            else {
                continue;
            };
            relationships.push(LocalGeometryRelationship {
                picks: if a_is_riser {
                    [left, right]
                } else {
                    [right, left]
                },
                kind: "riser".into(),
                signed_separation_mm: Some(height),
            });
        }
    }
    LocalGeometryContext {
        picks,
        relationships,
    }
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct HistoryTraceStatus {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct InterferenceReply {
    pub workspace_id: String,
    pub revision: String,
    pub pose_version: u64,
    pub proxy: Option<collision::Report>,
    pub exact: Option<ExactInterference>,
}

/// What a mesh selection spans along the model axes, Z first because models
/// are Z-up: "Spans Z 36.80-48.50 mm (11.70 mm tall), X 7.00, Y 5.00-12.40."
/// A range is written `lo–hi` (`lo to hi` when a bound is negative); an axis the
/// selection does not extend along gives its single coordinate. Heights and
/// widths read off this are unambiguous, whatever the face's own normal.
pub fn axis_extent(min: [f64; 3], max: [f64; 3]) -> String {
    const FLAT: f64 = 0.005;
    let range = |axis: usize| {
        let (low, high) = (min[axis], max[axis]);
        if high - low < FLAT {
            format!("{:.2}", (low + high) / 2.0 + 0.0)
        } else if low < 0.0 || high < 0.0 {
            format!("{:.2} to {:.2}", low + 0.0, high + 0.0)
        } else {
            format!("{low:.2}–{high:.2}")
        }
    };
    let height = max[2] - min[2];
    let z = if height < FLAT {
        format!("Z {} mm (no height)", range(2))
    } else {
        format!("Z {} mm ({height:.2} mm tall)", range(2))
    };
    format!("Spans {z}, X {}, Y {}.", range(0), range(1))
}

#[cfg(test)]
mod extent_tests {
    use super::axis_extent;

    #[test]
    fn extent_names_height_along_z_first() {
        assert_eq!(
            axis_extent([7.0, 5.0, 36.8], [7.0, 12.4, 48.5]),
            "Spans Z 36.80–48.50 mm (11.70 mm tall), X 7.00, Y 5.00–12.40."
        );
        assert_eq!(
            axis_extent([-2.0, 0.0, 1.0], [3.0, 0.0, 1.0]),
            "Spans Z 1.00 mm (no height), X -2.00 to 3.00, Y 0.00."
        );
    }
}

#[cfg(test)]
mod fastener_contract_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn part_properties_round_trip_explicit_fastener_metadata() {
        let value = json!({
            "id": "part-id", "instance_id": "bolt", "name": "bolt", "position": [0,0,0],
            "volume": 10.0, "area": 20.0, "shape_kind": "Solid", "face_count": 6,
            "edge_count": 12, "features": {}, "feature_kinds": {}, "accuracy": "exact",
            "units": "mm", "geometry_fingerprint": {"format": "brep", "sha256": "hash"},
            "dimensions": [], "fastener": {"kind": "bolt", "size": "M8", "length": 20.0, "mates": ["plate"]}
        });
        let part: PartProperties = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(part).unwrap()["fastener"],
            value["fastener"]
        );
    }

    #[test]
    fn a_thin_perpendicular_face_is_a_riser() {
        let riser = Bounds {
            min: [16.0, 4.0, 36.8],
            max: [16.05, 10.0, 37.0],
            size: [0.05, 6.0, 0.2],
        };
        let plane = Bounds {
            min: [16.0, 4.0, 36.8],
            max: [44.0, 12.0, 36.8],
            size: [28.0, 8.0, 0.0],
        };
        let (riser_first, height) =
            super::riser_step([1.0, 0.0, 0.0], &riser, [0.0, 0.0, 1.0], &plane).unwrap();
        assert!(riser_first);
        assert!((height - 0.2).abs() < 1e-6);
    }
}
