//! STEP assembly structure and names/colours (X1.5, X1.6).
//!
//! Builds a typed product-structure tree from a parsed [`StepFile`]:
//! `PRODUCT`, `PRODUCT_DEFINITION_FORMATION`, `PRODUCT_DEFINITION`,
//! `NEXT_ASSEMBLY_USAGE_OCCURRENCE`, `CONTEXT_DEPENDENT_SHAPE_REPRESENTATION`,
//! `REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION`,
//! `ITEM_DEFINED_TRANSFORMATION`, and `MAPPED_ITEM`/`REPRESENTATION_MAP`.
//! Definitions are shared by all occurrences that reference the same product
//! definition or shape representation. Rigid placements are composed through
//! nested occurrences as row-major 4x4 matrices in millimetres.
//!
//! Presentation metadata (`STYLED_ITEM`, `OVER_RIDING_STYLED_ITEM`,
//! `COLOUR_RGB`, `DRAUGHTING_PRE_DEFINED_COLOUR`) is resolved at face, solid
//! and occurrence/instance level. Overrides use `OVER_RIDING_STYLED_ITEM` and
//! take precedence over ordinary styled items; an instance override takes
//! precedence over face, solid and product colours. Presentation layers
//! (`PRESENTATION_LAYER_ASSIGNMENT`) are ignored for geometry and colours and
//! listed in the import report.
//!
//! Missing `#id` references fail with `STEP_DANGLING_REFERENCE`; unsupported
//! structural entities (transformation operators, relationship shapes, style
//! entities, product definitions without shapes) fail with
//! `STEP_UNSUPPORTED_ENTITY`. Malformed parameters fail with
//! `STEP_INVALID_ASSEMBLY`.
//!
//! [`StepAssembly::hierarchy_json`] and [`StepAssembly::import_report`] emit
//! the hierarchy shape consumed by the existing importer (`imported_roots`,
//! `imported_name`, `selected_component`, `hierarchy`, and occurrence stubs
//! with `name`, `kind`, `valid`, `location`, `color`, `children`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::step::{
    self, Entity, Instance as StepInstance, Parameter, Record, StepFile, STEP_REFERENCE_CYCLE,
};
use super::step_geometry::{GeometryDecoder, Placement};
use super::step_units::{
    self, AngleUnit, LengthUnit, StepError, StepMetadata, STEP_INVALID_UNITS,
};

pub use super::step_units::{STEP_DANGLING_REFERENCE, STEP_SYNTAX, STEP_UNSUPPORTED_ENTITY};

/// Assembly structure parameters are malformed or inconsistent.
pub const STEP_INVALID_ASSEMBLY: &str = "STEP_INVALID_ASSEMBLY";
/// A requested named component is not present in the imported assembly.
pub const STEP_ASSEMBLY_COMPONENT_NOT_FOUND: &str = "STEP_ASSEMBLY_COMPONENT_NOT_FOUND";
/// Maximum occurrence nesting accepted while walking the product tree.
pub const MAX_NESTING_DEPTH: usize = 32;

// ---------------------------------------------------------------------------
// Public data model
// ---------------------------------------------------------------------------

/// An RGB colour in the 0..=1 range as written in a STEP file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RgbColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl RgbColor {
    pub const fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }

    pub const fn to_array(self) -> [f64; 3] {
        [self.r, self.g, self.b]
    }
}

fn color_json(color: RgbColor) -> Value {
    json!([color.r, color.g, color.b])
}

/// A rigid, orientation-preserving transformation stored as a row-major 4x4
/// matrix. The bottom row is always `[0, 0, 0, 1]`.
///
/// `apply_point` maps a point in the placed child coordinates into the
/// parent coordinates: `world = M * [x, y, z, 1]^T`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidTransform {
    pub matrix: [[f64; 4]; 4],
}

impl RigidTransform {
    pub const IDENTITY: Self = Self {
        matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub const fn identity() -> Self {
        Self::IDENTITY
    }

    pub fn from_translation(translation: [f64; 3]) -> Self {
        let mut matrix = Self::IDENTITY.matrix;
        matrix[0][3] = translation[0];
        matrix[1][3] = translation[1];
        matrix[2][3] = translation[2];
        Self { matrix }
    }

    pub fn from_placement(placement: &Placement) -> Self {
        let x = placement.x_axis;
        let y = placement.y_axis;
        let z = placement.z_axis;
        let t = placement.location;
        Self {
            matrix: [
                [x[0], y[0], z[0], t[0]],
                [x[1], y[1], z[1], t[1]],
                [x[2], y[2], z[2], t[2]],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    pub fn from_axes(origin: [f64; 3], x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> Self {
        Self {
            matrix: [
                [x[0], y[0], z[0], origin[0]],
                [x[1], y[1], z[1], origin[1]],
                [x[2], y[2], z[2], origin[2]],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    pub fn translation(&self) -> [f64; 3] {
        [
            self.matrix[0][3],
            self.matrix[1][3],
            self.matrix[2][3],
        ]
    }

    /// `self` applied after `inner`: `(self * inner)(p) = self(inner(p))`.
    pub fn compose(&self, inner: &Self) -> Self {
        let mut out = [[0.0; 4]; 4];
        for row in 0..4 {
            for column in 0..4 {
                out[row][column] = (0..4)
                    .map(|k| self.matrix[row][k] * inner.matrix[k][column])
                    .sum();
            }
        }
        Self { matrix: out }
    }

    /// Inverse of a rigid transform: transpose the rotation and negate the
    /// rotated translation.
    pub fn inverse(&self) -> Self {
        let mut out = Self::IDENTITY;
        for row in 0..3 {
            for column in 0..3 {
                out.matrix[row][column] = self.matrix[column][row];
            }
        }
        let t = self.translation();
        for row in 0..3 {
            out.matrix[row][3] = -(
                out.matrix[row][0] * t[0]
                    + out.matrix[row][1] * t[1]
                    + out.matrix[row][2] * t[2]
            );
        }
        out
    }

    pub fn apply_vector(&self, vector: [f64; 3]) -> [f64; 3] {
        [
            self.matrix[0][0] * vector[0]
                + self.matrix[0][1] * vector[1]
                + self.matrix[0][2] * vector[2],
            self.matrix[1][0] * vector[0]
                + self.matrix[1][1] * vector[1]
                + self.matrix[1][2] * vector[2],
            self.matrix[2][0] * vector[0]
                + self.matrix[2][1] * vector[1]
                + self.matrix[2][2] * vector[2],
        ]
    }

    pub fn apply_point(&self, point: [f64; 3]) -> [f64; 3] {
        let v = self.apply_vector(point);
        let t = self.translation();
        [v[0] + t[0], v[1] + t[1], v[2] + t[2]]
    }

    pub fn approx_eq(&self, other: &Self, tolerance: f64) -> bool {
        self.matrix
            .iter()
            .zip(other.matrix.iter())
            .all(|(a, b)| {
                a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| (x - y).abs() <= tolerance)
            })
    }

    pub fn to_json(&self) -> Value {
        Value::Array(
            self.matrix
                .iter()
                .map(|row| Value::Array(row.iter().map(|value| json!(value)).collect()))
                .collect(),
        )
    }
}

/// The resolved target of a styled item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleTarget {
    Face(u64),
    Solid(u64),
    Instance(u64),
    Definition(usize),
    Other(u64),
}

/// One resolved `STYLED_ITEM` or `OVER_RIDING_STYLED_ITEM`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorAssignment {
    pub styled_item: u64,
    pub name: String,
    pub target: StyleTarget,
    pub color: RgbColor,
    pub overriding: bool,
    pub overridden_styled_item: Option<u64>,
}

/// One ignored `PRESENTATION_LAYER_ASSIGNMENT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerAssignment {
    pub entity: u64,
    pub name: String,
    pub description: String,
    pub assigned_items: Vec<u64>,
}

/// One shared product/shape definition. Occurrences reference the same
/// `Definition` when they place the same product definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    /// Product name, or empty for an unnamed shape definition.
    pub name: String,
    pub product_id: Option<u64>,
    pub product_definition_id: Option<u64>,
    /// Shape representations joined into this definition (identity
    /// relationships are already folded into the group).
    pub representations: Vec<u64>,
    /// Solid representation items owned by this definition.
    pub solids: Vec<u64>,
    /// All face ids owned by this definition (`solid_faces` plus direct faces).
    pub faces: Vec<u64>,
    /// Faces of each owned solid, in shell order.
    pub solid_faces: BTreeMap<u64, Vec<u64>>,
    /// Indices into [`StepAssembly::instances`] placed by this definition.
    pub child_instances: Vec<usize>,
    /// Product/representation-level colour, when styled.
    pub color: Option<RgbColor>,
}

/// How an occurrence was placed by the STEP file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceKind {
    /// A `NEXT_ASSEMBLY_USAGE_OCCURRENCE` placed through CDSR/RRWT/IDT.
    NextAssemblyUsage,
    /// A `MAPPED_ITEM` referencing a `REPRESENTATION_MAP`.
    MappedItem,
}

/// One occurrence link inside a definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// NAUO id or `MAPPED_ITEM` id.
    pub id: u64,
    pub kind: InstanceKind,
    /// NAUO name, mapped item name, or the child product name when unnamed.
    pub name: String,
    /// Raw NAUO identifier/label or mapped item name.
    pub label: String,
    pub product_name: String,
    pub parent: usize,
    pub child: usize,
    /// Child coordinates placed in the parent coordinates.
    pub transform: RigidTransform,
}

/// One placed solid/occurrence in the flattened assembly.
#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    /// NAUO/MAPPED_ITEM id, or the product-definition/representation id for a
    /// standalone root part.
    pub id: u64,
    pub name: String,
    pub product_name: String,
    pub definition: usize,
    /// Indices into [`StepAssembly::instances`] from the root to this node.
    pub path: Vec<usize>,
    pub local_transform: RigidTransform,
    /// Composed world transform from the root.
    pub transform: RigidTransform,
    /// Effective occurrence colour (instance override, then solid/definition).
    pub color: Option<RgbColor>,
    pub instance_color: Option<RgbColor>,
    pub solids: Vec<OccurrenceSolid>,
    pub faces: Vec<OccurrenceFace>,
}

/// One solid inside a flattened occurrence with its effective colour.
#[derive(Clone, Debug, PartialEq)]
pub struct OccurrenceSolid {
    pub solid: u64,
    pub color: Option<RgbColor>,
}

/// One face inside a flattened occurrence with its effective colour.
#[derive(Clone, Debug, PartialEq)]
pub struct OccurrenceFace {
    pub face: u64,
    pub solid: Option<u64>,
    pub color: Option<RgbColor>,
}

/// Options for [`StepAssembly::import_report`].
#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    /// Named leaf component to select (the importer's `component` param).
    pub component: Option<String>,
    /// Managed asset key; its stem is used for free-root selection.
    pub asset: Option<String>,
}

impl ImportOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_component(mut self, component: impl Into<String>) -> Self {
        self.component = Some(component.into());
        self
    }

    pub fn with_asset(mut self, asset: impl Into<String>) -> Self {
        self.asset = Some(asset.into());
        self
    }
}

/// Parsed STEP assembly tree, presentation colours and ignored layers.
#[derive(Clone, Debug, PartialEq)]
pub struct StepAssembly {
    pub definitions: Vec<Definition>,
    pub instances: Vec<Instance>,
    pub roots: Vec<usize>,
    pub occurrences: Vec<Occurrence>,
    pub styles: Vec<ColorAssignment>,
    pub layers: Vec<LayerAssignment>,
    pub face_colors: BTreeMap<u64, RgbColor>,
    pub solid_colors: BTreeMap<u64, RgbColor>,
    pub instance_colors: BTreeMap<u64, RgbColor>,
    pub definition_colors: BTreeMap<usize, RgbColor>,
}

// ---------------------------------------------------------------------------
// Internal raw tables
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ProductRow {
    id: String,
    name: String,
}

#[derive(Clone, Debug)]
struct ResolvedProductDefinition {
    product_id: u64,
    product_name: String,
}

#[derive(Clone, Debug)]
struct NauoRow {
    label: String,
    name: String,
    parent: u64,
    child: u64,
}

#[derive(Clone, Debug)]
struct MappedItemRow {
    name: String,
    map_ref: u64,
    target_ref: u64,
}

#[derive(Clone, Debug)]
struct RepresentationRow {
    items: Vec<u64>,
}

#[derive(Clone, Copy, Debug)]
struct RelationshipRow {
    rep1: u64,
    rep2: u64,
    transformation: Option<u64>,
}

#[derive(Default)]
struct Tables {
    products: BTreeMap<u64, ProductRow>,
    formations: BTreeMap<u64, u64>,
    product_definitions: BTreeMap<u64, u64>,
    pds: BTreeMap<u64, u64>,
    sdrs: Vec<(u64, u64)>,
    representations: BTreeMap<u64, RepresentationRow>,
    nauos: BTreeMap<u64, NauoRow>,
    mapped_items: BTreeMap<u64, MappedItemRow>,
    cdsrs: Vec<(u64, u64)>,
    relationship_ids: BTreeSet<u64>,
    styled_ids: Vec<u64>,
    layers: Vec<LayerAssignment>,
}

// ---------------------------------------------------------------------------
// Entry points and JSON output
// ---------------------------------------------------------------------------

impl StepAssembly {
    /// Parse raw Part 21 bytes and build the assembly structure.
    pub fn parse(input: impl AsRef<[u8]>) -> Result<Self, StepError> {
        let file = step::parse(input.as_ref()).map_err(StepError::from)?;
        Self::from_step_file(&file)
    }

    /// Build the assembly structure from an already parsed STEP file.
    pub fn from_step_file(file: &StepFile) -> Result<Self, StepError> {
        let metadata = metadata_for(file)?;
        let tables = scan_tables(file)?;

        let groups = build_groups(file, &tables)?;
        let resolved_pds = resolve_product_definitions(file, &tables)?;
        let pd_group = map_product_definitions_to_groups(file, &tables, &groups)?;

        let mut group_reps: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for &rep_id in tables.representations.keys() {
            if let Some(group) = groups.find(rep_id) {
                group_reps.entry(group).or_default().push(rep_id);
            }
        }

        let mut definitions = Vec::new();
        let mut pd_to_def: HashMap<u64, usize> = HashMap::new();
        let mut group_to_def: HashMap<u64, usize> = HashMap::new();

        for (&pd_id, &group) in &pd_group {
            if group_to_def.contains_key(&group) {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!(
                        "product definitions share shape representation group #{group}"
                    ),
                )
                .with_entity(pd_id));
            }
            let Some(resolved) = resolved_pds.get(&pd_id) else {
                continue;
            };
            let reps = group_reps.get(&group).cloned().unwrap_or_default();
            let geometry = collect_geometry_for_group(file, &tables, &reps)?;
            let index = definitions.len();
            definitions.push(Definition {
                name: resolved.product_name.clone(),
                product_id: Some(resolved.product_id),
                product_definition_id: Some(pd_id),
                representations: reps,
                solids: geometry.solids,
                faces: geometry.faces,
                solid_faces: geometry.solid_faces,
                child_instances: Vec::new(),
                color: None,
            });
            pd_to_def.insert(pd_id, index);
            group_to_def.insert(group, index);
        }

        // Shape groups without a product definition (for example an unnamed
        // mapped representation) become synthetic definitions when they carry
        // geometry or mapped-item children.
        for (&group, reps) in &group_reps {
            if group_to_def.contains_key(&group) {
                continue;
            }
            let geometry = collect_geometry_for_group(file, &tables, reps)?;
            let has_mapped = reps.iter().any(|rep_id| {
                tables
                    .representations
                    .get(rep_id)
                    .is_some_and(|rep| {
                        rep.items
                            .iter()
                            .any(|item| tables.mapped_items.contains_key(item))
                    })
            });
            if !geometry.solids.is_empty() || !geometry.faces.is_empty() || has_mapped {
                let index = definitions.len();
                definitions.push(Definition {
                    name: String::new(),
                    product_id: None,
                    product_definition_id: None,
                    representations: reps.clone(),
                    solids: geometry.solids,
                    faces: geometry.faces,
                    solid_faces: geometry.solid_faces,
                    child_instances: Vec::new(),
                    color: None,
                });
                group_to_def.insert(group, index);
            }
        }

        let transformed_relations = build_relationships(file, &tables)?;

        // Resolve CDSR placements onto their NAUO occurrences.
        let mut nauo_placements: HashMap<u64, (u64, u64)> = HashMap::new();
        for &(relation_ref, pds_ref) in &tables.cdsrs {
            let pds_instance = instance_or_dangling(file, pds_ref)?;
            let Some(&placed_definition) = tables.pds.get(&pds_ref) else {
                return Err(unsupported_instance(
                    pds_instance,
                    "expected PRODUCT_DEFINITION_SHAPE",
                ));
            };
            instance_or_dangling(file, placed_definition)?;
            if !tables.nauos.contains_key(&placed_definition) {
                let target = instance_or_dangling(file, placed_definition)?;
                return Err(unsupported_instance(
                    target,
                    "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION must place a NEXT_ASSEMBLY_USAGE_OCCURRENCE",
                ));
            }
            if let Some(previous) =
                nauo_placements.insert(placed_definition, (relation_ref, pds_ref))
            {
                if previous.0 != relation_ref {
                    return Err(StepError::new(
                        STEP_UNSUPPORTED_ENTITY,
                        format!(
                            "NEXT_ASSEMBLY_USAGE_OCCURRENCE #{placed_definition} has multiple placements"
                        ),
                    )
                    .with_entity(placed_definition));
                }
            }
        }

        let mut instances: Vec<Instance> = Vec::new();
        let mut used_as_child: BTreeSet<usize> = BTreeSet::new();

        for (&nauo_id, nauo) in &tables.nauos {
            let parent_def =
                product_definition_index(file, &resolved_pds, &pd_to_def, nauo.parent)?;
            let child_def =
                product_definition_index(file, &resolved_pds, &pd_to_def, nauo.child)?;
            let Some(&(relation_ref, _)) = nauo_placements.get(&nauo_id) else {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!(
                        "NEXT_ASSEMBLY_USAGE_OCCURRENCE #{nauo_id} has no placement"
                    ),
                )
                .with_entity(nauo_id));
            };
            let Some(&relationship) = transformed_relations.get(&relation_ref) else {
                let relation_instance = instance_or_dangling(file, relation_ref)?;
                return Err(unsupported_instance(
                    relation_instance,
                    "expected REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION",
                ));
            };
            let local = relate_relationship(
                file,
                &metadata,
                &tables,
                &groups,
                relation_ref,
                relationship,
                &definitions,
                parent_def,
                child_def,
            )?;
            let child_name = definitions[child_def].name.clone();
            let display_name = if !nauo.name.is_empty() {
                nauo.name.clone()
            } else if !child_name.is_empty() {
                child_name.clone()
            } else if !nauo.label.is_empty() {
                nauo.label.clone()
            } else {
                format!("part_{nauo_id}")
            };
            let instance_index = instances.len();
            instances.push(Instance {
                id: nauo_id,
                kind: InstanceKind::NextAssemblyUsage,
                name: display_name,
                label: nauo.label.clone(),
                product_name: child_name,
                parent: parent_def,
                child: child_def,
                transform: local,
            });
            definitions[parent_def].child_instances.push(instance_index);
            used_as_child.insert(child_def);
        }

        // Mapped items place another representation in the representation
        // that lists them.
        let mut mapped_parent: HashMap<u64, u64> = HashMap::new();
        for (&rep_id, rep) in &tables.representations {
            for &item in &rep.items {
                if tables.mapped_items.contains_key(&item) {
                    if let Some(previous) = mapped_parent.insert(item, rep_id) {
                        if previous != rep_id {
                            return Err(StepError::new(
                                STEP_UNSUPPORTED_ENTITY,
                                format!(
                                    "MAPPED_ITEM #{item} is placed by multiple representations"
                                ),
                            )
                            .with_entity(item));
                        }
                    }
                }
            }
        }

        for (&mapped_id, mapped) in &tables.mapped_items {
            let Some(&parent_rep) = mapped_parent.get(&mapped_id) else {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!("MAPPED_ITEM #{mapped_id} is not used by any representation"),
                )
                .with_entity(mapped_id));
            };
            let parent_group = group_of_representation(file, &tables, &groups, parent_rep)?;
            let parent_def = if let Some(&index) = group_to_def.get(&parent_group) {
                index
            } else {
                let reps = group_reps.get(&parent_group).cloned().unwrap_or_default();
                let geometry = collect_geometry_for_group(file, &tables, &reps)?;
                let index = definitions.len();
                definitions.push(Definition {
                    name: String::new(),
                    product_id: None,
                    product_definition_id: None,
                    representations: reps,
                    solids: geometry.solids,
                    faces: geometry.faces,
                    solid_faces: geometry.solid_faces,
                    child_instances: Vec::new(),
                    color: None,
                });
                group_to_def.insert(parent_group, index);
                index
            };

            let map_instance = instance_or_dangling(file, mapped.map_ref)?;
            let Some(map_record) = step_units::find_record(map_instance, "REPRESENTATION_MAP")
            else {
                return Err(unsupported_instance(
                    map_instance,
                    "expected REPRESENTATION_MAP",
                ));
            };
            if map_record.parameters.len() < 2 {
                return Err(invalid_entity(
                    map_instance.id,
                    "REPRESENTATION_MAP expects mapping_origin and mapped_representation",
                ));
            }
            let origin_ref =
                param_reference(&map_record.parameters[0], map_instance.id, "mapping_origin")?;
            let mapped_rep_ref = param_reference(
                &map_record.parameters[1],
                map_instance.id,
                "mapped_representation",
            )?;
            let origin = decode_placement_like(file, &metadata, origin_ref)?;
            let target = decode_placement_like(file, &metadata, mapped.target_ref)?;
            let placement = agreed_placement(origin, target, mapped_id)?;

            let mapped_rep_instance = instance_or_dangling(file, mapped_rep_ref)?;
            if !tables.representations.contains_key(&mapped_rep_ref) {
                return Err(unsupported_instance(
                    mapped_rep_instance,
                    "expected shape representation",
                ));
            }
            let target_group = groups
                .find(mapped_rep_ref)
                .ok_or_else(|| invalid_entity(mapped_rep_ref, "unknown representation group"))?;
            let target_def = if let Some(&index) = group_to_def.get(&target_group) {
                index
            } else {
                let reps = group_reps.get(&target_group).cloned().unwrap_or_default();
                let geometry = collect_geometry_for_group(file, &tables, &reps)?;
                let index = definitions.len();
                definitions.push(Definition {
                    name: String::new(),
                    product_id: None,
                    product_definition_id: None,
                    representations: reps,
                    solids: geometry.solids,
                    faces: geometry.faces,
                    solid_faces: geometry.solid_faces,
                    child_instances: Vec::new(),
                    color: None,
                });
                group_to_def.insert(target_group, index);
                index
            };

            let child_name = definitions[target_def].name.clone();
            let display_name = if !mapped.name.is_empty() {
                mapped.name.clone()
            } else if !child_name.is_empty() {
                child_name.clone()
            } else {
                format!("part_{mapped_id}")
            };
            let instance_index = instances.len();
            instances.push(Instance {
                id: mapped_id,
                kind: InstanceKind::MappedItem,
                name: display_name,
                label: mapped.name.clone(),
                product_name: child_name,
                parent: parent_def,
                child: target_def,
                transform: placement,
            });
            definitions[parent_def].child_instances.push(instance_index);
            used_as_child.insert(target_def);
        }

        let roots: Vec<usize> = (0..definitions.len())
            .filter(|index| !used_as_child.contains(index))
            .collect();
        if roots.is_empty() {
            return Err(StepError::new(
                STEP_INVALID_ASSEMBLY,
                "STEP file has no root product or shape definition",
            ));
        }

        // Colours, overrides and layers.
        let mut styles = Vec::new();
        for &styled_id in &tables.styled_ids {
            let styled_instance = instance_or_dangling(file, styled_id)?;
            let record = match &styled_instance.entity {
                Entity::Simple(record)
                    if record.name == "STYLED_ITEM"
                        || record.name == "OVER_RIDING_STYLED_ITEM" =>
                {
                    record
                }
                _ => {
                    return Err(unsupported_instance(
                        styled_instance,
                        "expected STYLED_ITEM or OVER_RIDING_STYLED_ITEM",
                    ))
                }
            };
            let overriding = record.name == "OVER_RIDING_STYLED_ITEM";
            let required = if overriding { 4 } else { 3 };
            if record.parameters.len() < required {
                return Err(invalid_entity(
                    styled_id,
                    format!(
                        "{} expects at least {required} parameters, found {}",
                        record.name,
                        record.parameters.len()
                    ),
                ));
            }
            let name = param_string_lenient(&record.parameters[0], styled_id, "styled item name")?;
            let style_refs = param_reference_list(&record.parameters[1], styled_id, "styles")?;
            let item_ref = param_reference(&record.parameters[2], styled_id, "styled item")?;
            instance_or_dangling(file, item_ref)?;
            let overridden_styled_item = if overriding {
                let overridden =
                    param_reference(&record.parameters[3], styled_id, "overridden styled item")?;
                let overridden_instance = instance_or_dangling(file, overridden)?;
                let valid = matches!(
                    &overridden_instance.entity,
                    Entity::Simple(inner)
                        if inner.name == "STYLED_ITEM"
                            || inner.name == "OVER_RIDING_STYLED_ITEM"
                );
                if !valid {
                    return Err(unsupported_instance(
                        overridden_instance,
                        "expected overridden STYLED_ITEM",
                    ));
                }
                Some(overridden)
            } else {
                None
            };
            let Some(color) = resolve_style_color(file, &style_refs)? else {
                continue;
            };
            let target = classify_style_target(
                file,
                &tables,
                &definitions,
                &pd_to_def,
                &group_to_def,
                &groups,
                item_ref,
            )?;
            styles.push(ColorAssignment {
                styled_item: styled_id,
                name,
                target,
                color,
                overriding,
                overridden_styled_item,
            });
        }

        let mut face_colors: BTreeMap<u64, RgbColor> = BTreeMap::new();
        let mut solid_colors: BTreeMap<u64, RgbColor> = BTreeMap::new();
        let mut instance_colors: BTreeMap<u64, RgbColor> = BTreeMap::new();
        let mut definition_colors: BTreeMap<usize, RgbColor> = BTreeMap::new();
        for overriding in [false, true] {
            for assignment in styles
                .iter()
                .filter(|assignment| assignment.overriding == overriding)
            {
                match assignment.target {
                    StyleTarget::Face(id) => {
                        face_colors.insert(id, assignment.color);
                    }
                    StyleTarget::Solid(id) => {
                        solid_colors.insert(id, assignment.color);
                    }
                    StyleTarget::Instance(id) => {
                        instance_colors.insert(id, assignment.color);
                    }
                    StyleTarget::Definition(index) => {
                        definition_colors.insert(index, assignment.color);
                    }
                    StyleTarget::Other(_) => {}
                }
            }
        }
        for (&index, color) in &definition_colors {
            if let Some(definition) = definitions.get_mut(index) {
                definition.color = Some(*color);
            }
        }

        let colors = ColorMaps {
            face: face_colors.clone(),
            solid: solid_colors.clone(),
            instance: instance_colors.clone(),
            definition: definition_colors.clone(),
        };
        let root_names = root_display_names(&definitions, &roots);
        let mut occurrences = Vec::new();
        for (root_position, &root) in roots.iter().enumerate() {
            let name = root_names[root_position].clone();
            let mut path = Vec::new();
            let mut visiting = BTreeSet::new();
            collect_occurrences(
                &definitions,
                &instances,
                &colors,
                root,
                &name,
                None,
                RigidTransform::identity(),
                RigidTransform::identity(),
                &mut path,
                &mut visiting,
                &mut occurrences,
            )?;
        }

        Ok(Self {
            definitions,
            instances,
            roots,
            occurrences,
            styles,
            layers: tables.layers,
            face_colors,
            solid_colors,
            instance_colors,
            definition_colors,
        })
    }

    /// Hierarchy JSON compatible with the existing importer: a root array of
    /// `{name, product, kind, valid, location, transform, color, children}`
    /// nodes. Child `location` is the local translation; the full local rigid
    /// transform is carried in `transform`.
    pub fn hierarchy_json(&self) -> Value {
        let colors = ColorMaps {
            face: self.face_colors.clone(),
            solid: self.solid_colors.clone(),
            instance: self.instance_colors.clone(),
            definition: self.definition_colors.clone(),
        };
        let root_names = root_display_names(&self.definitions, &self.roots);
        let mut nodes = Vec::with_capacity(self.roots.len());
        for (root_position, &root) in self.roots.iter().enumerate() {
            let mut visiting = BTreeSet::new();
            let node = hierarchy_node(
                &self.definitions,
                &self.instances,
                &colors,
                root,
                &root_names[root_position],
                None,
                RigidTransform::identity(),
                &mut visiting,
            );
            match node {
                Ok(node) => nodes.push(node),
                Err(_) => nodes.push(json!({
                    "name": root_names[root_position],
                    "kind": "truncated",
                    "valid": false
                })),
            }
        }
        Value::Array(nodes)
    }

    /// Flat occurrence list with world transform, name, and resolved colours.
    pub fn occurrences_json(&self) -> Value {
        Value::Array(self.occurrences.iter().map(occurrence_json).collect())
    }

    /// Import report carrying the importer's existing metadata fields plus
    /// the flat occurrence list and ignored layer assignments.
    pub fn import_report(&self, options: &ImportOptions) -> Result<Value, StepError> {
        let requested = options
            .component
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let root_names = root_display_names(&self.definitions, &self.roots);

        let mut imported_name = if self.roots.len() == 1 {
            root_names.first().cloned().unwrap_or_else(|| "imported".into())
        } else {
            root_names
                .first()
                .cloned()
                .unwrap_or_else(|| "part_1".into())
        };

        if let Some(component) = requested {
            let found = self.occurrences.iter().any(|occurrence| {
                occurrence.name == component || occurrence.product_name == component
            });
            if !found {
                return Err(StepError::new(
                    STEP_ASSEMBLY_COMPONENT_NOT_FOUND,
                    format!("STEP component `{component}` was not found"),
                ));
            }
            imported_name = component.to_string();
        } else if self.roots.len() > 1
            && let Some(asset) = options.asset.as_deref()
            && let Some(stem) = asset_stem(asset)
        {
            let matches = root_names.iter().filter(|name| *name == stem).count();
            if matches == 1 {
                imported_name = stem.to_string();
            }
        }

        let layers: Vec<Value> = self
            .layers
            .iter()
            .map(|layer| {
                json!({
                    "entity": layer.entity,
                    "name": layer.name,
                    "description": layer.description,
                    "assigned_items": layer.assigned_items,
                })
            })
            .collect();
        let ignored_layers: Vec<&str> =
            self.layers.iter().map(|layer| layer.name.as_str()).collect();
        let components: Vec<&str> = self
            .occurrences
            .iter()
            .map(|occurrence| occurrence.name.as_str())
            .collect();

        Ok(json!({
            "imported_name": imported_name,
            "imported_roots": self.roots.len(),
            "selected_component": options.component.clone().unwrap_or_default(),
            "asset": options.asset.clone().unwrap_or_default(),
            "units": "mm",
            "hierarchy": self.hierarchy_json(),
            "occurrences": self.occurrences_json(),
            "layers": layers,
            "ignored_layers": ignored_layers,
            "components": components,
        }))
    }

    /// Find the first occurrence whose display name or product name matches.
    pub fn occurrence_by_name(&self, name: &str) -> Option<&Occurrence> {
        self.occurrences
            .iter()
            .find(|occurrence| occurrence.name == name || occurrence.product_name == name)
    }
}

fn occurrence_json(occurrence: &Occurrence) -> Value {
    json!({
        "id": occurrence.id,
        "name": occurrence.name,
        "product": occurrence.product_name,
        "definition": occurrence.definition,
        "path": occurrence.path,
        "location": occurrence.transform.translation(),
        "transform": occurrence.transform.to_json(),
        "color": occurrence.color.map(color_json).unwrap_or(Value::Null),
        "instance_color": occurrence.instance_color.map(color_json).unwrap_or(Value::Null),
        "solids": occurrence
            .solids
            .iter()
            .map(|solid| json!({
                "solid": solid.solid,
                "color": solid.color.map(color_json).unwrap_or(Value::Null),
            }))
            .collect::<Vec<_>>(),
        "faces": occurrence
            .faces
            .iter()
            .map(|face| json!({
                "face": face.face,
                "solid": face.solid,
                "color": face.color.map(color_json).unwrap_or(Value::Null),
            }))
            .collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// Scanning and structural resolution
// ---------------------------------------------------------------------------

fn metadata_for(file: &StepFile) -> Result<StepMetadata, StepError> {
    match StepMetadata::from_step_file(file) {
        Ok(metadata) => Ok(metadata),
        Err(error) if error.code == STEP_INVALID_UNITS && error.entity.is_none() => {
            // Structural snippets may omit unit contexts; default to mm/rad
            // so placements still decode in millimetres.
            Ok(StepMetadata {
                schema: step_units::detect_schema(file),
                length_unit: LengthUnit {
                    name: "MILLIMETRE".into(),
                    mm_per_unit: 1.0,
                },
                angle_unit: AngleUnit {
                    name: "RADIAN".into(),
                    rad_per_unit: 1.0,
                },
                uncertainty_mm: None,
                representations: Vec::new(),
            })
        }
        Err(error) => Err(error),
    }
}

fn scan_tables(file: &StepFile) -> Result<Tables, StepError> {
    let mut tables = Tables::default();
    for instance in &file.instances {
        match &instance.entity {
            Entity::Simple(record) => {
                scan_simple_record(&mut tables, instance, record)?;
            }
            Entity::Complex(records) => {
                for record in records {
                    if record.name == "REPRESENTATION_RELATIONSHIP"
                        || record.name == "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION"
                        || record.name == "SHAPE_REPRESENTATION_RELATIONSHIP"
                    {
                        tables.relationship_ids.insert(instance.id);
                    }
                }
            }
        }
    }
    Ok(tables)
}

fn scan_simple_record(
    tables: &mut Tables,
    instance: &StepInstance,
    record: &Record,
) -> Result<(), StepError> {
    let id = instance.id;
    match record.name.as_str() {
        "PRODUCT" => {
            if record.parameters.len() < 2 {
                return Err(invalid_entity(id, "PRODUCT expects id and name"));
            }
            let id_attr = param_string_lenient(&record.parameters[0], id, "product id")?;
            let name = param_string_lenient(&record.parameters[1], id, "product name")?;
            tables.products.insert(
                id,
                ProductRow {
                    id: id_attr.trim().to_string(),
                    name: name.trim().to_string(),
                },
            );
        }
        "PRODUCT_DEFINITION_FORMATION"
        | "PRODUCT_DEFINITION_FORMATION_WITH_SPECIFIED_SOURCE" => {
            if record.parameters.len() < 3 {
                return Err(invalid_entity(
                    id,
                    "PRODUCT_DEFINITION_FORMATION expects of_product",
                ));
            }
            let product_ref =
                param_reference(&record.parameters[2], id, "formation of_product")?;
            tables.formations.insert(id, product_ref);
        }
        "PRODUCT_DEFINITION" => {
            if record.parameters.len() < 3 {
                return Err(invalid_entity(
                    id,
                    "PRODUCT_DEFINITION expects product_definition_formation",
                ));
            }
            let formation_ref =
                param_reference(&record.parameters[2], id, "product definition formation")?;
            tables.product_definitions.insert(id, formation_ref);
        }
        "PRODUCT_DEFINITION_SHAPE" => {
            if record.parameters.len() < 3 {
                return Err(invalid_entity(
                    id,
                    "PRODUCT_DEFINITION_SHAPE expects definition",
                ));
            }
            let definition_ref =
                param_reference(&record.parameters[2], id, "product definition shape")?;
            tables.pds.insert(id, definition_ref);
        }
        "SHAPE_DEFINITION_REPRESENTATION" => {
            if record.parameters.len() < 2 {
                return Err(invalid_entity(
                    id,
                    "SHAPE_DEFINITION_REPRESENTATION expects definition and representation",
                ));
            }
            let definition =
                param_reference(&record.parameters[0], id, "shape definition")?;
            let representation =
                param_reference(&record.parameters[1], id, "used representation")?;
            tables.sdrs.push((definition, representation));
        }
        "NEXT_ASSEMBLY_USAGE_OCCURRENCE" => {
            if record.parameters.len() < 5 {
                return Err(invalid_entity(
                    id,
                    "NEXT_ASSEMBLY_USAGE_OCCURRENCE expects id, name, description, relating and related definitions",
                ));
            }
            let label = param_string_lenient(&record.parameters[0], id, "occurrence id")?;
            let name =
                param_string_lenient(&record.parameters[1], id, "occurrence name")?;
            let parent =
                param_reference(&record.parameters[3], id, "relating product definition")?;
            let child =
                param_reference(&record.parameters[4], id, "related product definition")?;
            tables.nauos.insert(
                id,
                NauoRow {
                    label: label.trim().to_string(),
                    name: name.trim().to_string(),
                    parent,
                    child,
                },
            );
        }
        "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION" => {
            if record.parameters.len() < 2 {
                return Err(invalid_entity(
                    id,
                    "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION expects relationship and definition shape",
                ));
            }
            let relation = param_reference(&record.parameters[0], id, "representation relation")?;
            let shape =
                param_reference(&record.parameters[1], id, "represented product relation")?;
            tables.cdsrs.push((relation, shape));
        }
        "MAPPED_ITEM" => {
            if record.parameters.len() < 3 {
                return Err(invalid_entity(
                    id,
                    "MAPPED_ITEM expects name, mapping source and mapping target",
                ));
            }
            let name = param_string_lenient(&record.parameters[0], id, "mapped item name")?;
            let map_ref = param_reference(&record.parameters[1], id, "mapping source")?;
            let target_ref = param_reference(&record.parameters[2], id, "mapping target")?;
            tables.mapped_items.insert(
                id,
                MappedItemRow {
                    name: name.trim().to_string(),
                    map_ref,
                    target_ref,
                },
            );
        }
        "STYLED_ITEM" | "OVER_RIDING_STYLED_ITEM" => {
            tables.styled_ids.push(id);
        }
        "PRESENTATION_LAYER_ASSIGNMENT"
        | "PRESENTATION_LAYER_WITH_STYLES"
        | "PRESENTATION_LAYER" => {
            let name = record
                .parameters
                .first()
                .map(|parameter| param_string_lenient(parameter, id, "layer name"))
                .transpose()?
                .unwrap_or_default()
                .trim()
                .to_string();
            let description = record
                .parameters
                .get(1)
                .map(|parameter| param_string_lenient(parameter, id, "layer description"))
                .transpose()?
                .unwrap_or_default()
                .trim()
                .to_string();
            let assigned_items = record
                .parameters
                .get(2)
                .map(|parameter| param_reference_list(parameter, id, "layer assigned items"))
                .transpose()?
                .unwrap_or_default();
            tables.layers.push(LayerAssignment {
                entity: id,
                name,
                description,
                assigned_items,
            });
        }
        name if is_shape_representation_name(name) => {
            let items = parse_representation_items(record, id)?;
            tables.representations.insert(id, RepresentationRow { items });
        }
        "SHAPE_REPRESENTATION_RELATIONSHIP"
        | "REPRESENTATION_RELATIONSHIP"
        | "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION" => {
            tables.relationship_ids.insert(id);
        }
        _ => {}
    }
    Ok(())
}

fn parse_representation_items(record: &Record, id: u64) -> Result<Vec<u64>, StepError> {
    let params = &record.parameters;
    if params.is_empty() {
        return Err(invalid_entity(id, "representation has no parameters"));
    }
    let items_param = if matches!(params[0], Parameter::List(_)) {
        &params[0]
    } else if params.len() >= 2 {
        &params[1]
    } else {
        return Err(invalid_entity(id, "representation has no item list"));
    };
    param_reference_list(items_param, id, "representation items")
}

fn is_shape_representation_name(name: &str) -> bool {
    name == "SHAPE_REPRESENTATION" || name.ends_with("_SHAPE_REPRESENTATION")
}

fn resolve_product_definitions(
    file: &StepFile,
    tables: &Tables,
) -> Result<BTreeMap<u64, ResolvedProductDefinition>, StepError> {
    let mut resolved = BTreeMap::new();
    for (&pd_id, &formation_ref) in &tables.product_definitions {
        let formation_instance = instance_or_dangling(file, formation_ref)?;
        let Some(&product_ref) = tables.formations.get(&formation_ref) else {
            return Err(unsupported_instance(
                formation_instance,
                "expected PRODUCT_DEFINITION_FORMATION",
            ));
        };
        let product_instance = instance_or_dangling(file, product_ref)?;
        let Some(product) = tables.products.get(&product_ref) else {
            return Err(unsupported_instance(product_instance, "expected PRODUCT"));
        };
        let product_name = if !product.name.is_empty() {
            product.name.clone()
        } else if !product.id.is_empty() {
            product.id.clone()
        } else {
            String::new()
        };
        resolved.insert(
            pd_id,
            ResolvedProductDefinition {
                product_id: product_ref,
                product_name,
            },
        );
    }
    Ok(resolved)
}

fn build_groups(file: &StepFile, tables: &Tables) -> Result<Groups, StepError> {
    let mut groups = Groups::new(tables.representations.keys().copied());
    let mut parsed = BTreeMap::new();
    let mut identities = Vec::new();
    for &relation_id in &tables.relationship_ids {
        let relationship = parse_relationship_instance(file, relation_id)?;
        instance_or_dangling(file, relationship.rep1)?;
        instance_or_dangling(file, relationship.rep2)?;
        if let Some(transformation) = relationship.transformation {
            instance_or_dangling(file, transformation)?;
            parsed.insert(relation_id, relationship);
        } else if tables.representations.contains_key(&relationship.rep1)
            && tables.representations.contains_key(&relationship.rep2)
        {
            identities.push((relationship.rep1, relationship.rep2));
        }
    }
    for (a, b) in identities {
        groups.union(a, b);
    }
    Ok(groups)
}

fn build_relationships(
    file: &StepFile,
    tables: &Tables,
) -> Result<BTreeMap<u64, RelationshipRow>, StepError> {
    let mut transformed = BTreeMap::new();
    for &relation_id in &tables.relationship_ids {
        let relationship = parse_relationship_instance(file, relation_id)?;
        if relationship.transformation.is_some() {
            instance_or_dangling(file, relationship.rep1)?;
            instance_or_dangling(file, relationship.rep2)?;
            if let Some(transformation) = relationship.transformation {
                instance_or_dangling(file, transformation)?;
            }
            transformed.insert(relation_id, relationship);
        }
    }
    Ok(transformed)
}

fn map_product_definitions_to_groups(
    file: &StepFile,
    tables: &Tables,
    groups: &Groups,
) -> Result<BTreeMap<u64, u64>, StepError> {
    let mut pd_group = BTreeMap::new();
    for &(pds_ref, representation_ref) in &tables.sdrs {
        let pds_instance = instance_or_dangling(file, pds_ref)?;
        let Some(&definition_ref) = tables.pds.get(&pds_ref) else {
            return Err(unsupported_instance(
                pds_instance,
                "expected PRODUCT_DEFINITION_SHAPE",
            ));
        };
        instance_or_dangling(file, definition_ref)?;
        let representation_instance = instance_or_dangling(file, representation_ref)?;
        if !tables.representations.contains_key(&representation_ref) {
            return Err(unsupported_instance(
                representation_instance,
                "expected shape representation",
            ));
        }
        if !tables.product_definitions.contains_key(&definition_ref) {
            // A shape definition representation of an occurrence or other
            // shape does not define a product's own representation.
            continue;
        }
        let Some(group) = groups.find(representation_ref) else {
            return Err(invalid_entity(
                representation_ref,
                "representation is missing from the shape group table",
            ));
        };
        if let Some(previous) = pd_group.insert(definition_ref, group) {
            if previous != group {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!(
                        "PRODUCT_DEFINITION #{definition_ref} has multiple shape representations"
                    ),
                )
                .with_entity(definition_ref));
            }
        }
    }
    Ok(pd_group)
}

fn product_definition_index(
    file: &StepFile,
    resolved: &BTreeMap<u64, ResolvedProductDefinition>,
    pd_to_def: &HashMap<u64, usize>,
    pd_id: u64,
) -> Result<usize, StepError> {
    if let Some(&index) = pd_to_def.get(&pd_id) {
        return Ok(index);
    }
    match file.instance(pd_id) {
        None => Err(dangling(pd_id)),
        Some(instance) => {
            if resolved.contains_key(&pd_id) {
                Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!("PRODUCT_DEFINITION #{pd_id} has no shape representation"),
                )
                .with_entity(pd_id))
            } else {
                Err(unsupported_instance(instance, "expected PRODUCT_DEFINITION"))
            }
        }
    }
}

fn group_of_representation(
    file: &StepFile,
    tables: &Tables,
    groups: &Groups,
    rep_id: u64,
) -> Result<u64, StepError> {
    let instance = instance_or_dangling(file, rep_id)?;
    if !tables.representations.contains_key(&rep_id) {
        return Err(unsupported_instance(instance, "expected shape representation"));
    }
    groups
        .find(rep_id)
        .ok_or_else(|| invalid_entity(rep_id, "unknown representation group"))
}

// ---------------------------------------------------------------------------
// Geometry (solids and faces) extracted from shape representations
// ---------------------------------------------------------------------------

struct GeometryCollection {
    solids: Vec<u64>,
    faces: Vec<u64>,
    solid_faces: BTreeMap<u64, Vec<u64>>,
}

fn collect_geometry_for_group(
    file: &StepFile,
    tables: &Tables,
    representations: &[u64],
) -> Result<GeometryCollection, StepError> {
    let mut collection = GeometryCollection {
        solids: Vec::new(),
        faces: Vec::new(),
        solid_faces: BTreeMap::new(),
    };
    for &rep_id in representations {
        let Some(rep) = tables.representations.get(&rep_id) else {
            continue;
        };
        for &item in &rep.items {
            let instance = instance_or_dangling(file, item)?;
            if is_solid_instance(instance) {
                push_unique(&mut collection.solids, item);
                let faces = collect_solid_faces(file, instance)?;
                let entry = collection.solid_faces.entry(item).or_default();
                for face in &faces {
                    push_unique(entry, *face);
                    push_unique(&mut collection.faces, *face);
                }
            } else if is_shell_instance(instance) {
                let mut faces = Vec::new();
                let mut visited = HashSet::new();
                collect_shell_faces(file, item, &mut faces, &mut visited)?;
                for face in faces {
                    push_unique(&mut collection.faces, face);
                }
            } else if is_face_instance(instance) {
                push_unique(&mut collection.faces, item);
            }
        }
    }
    Ok(collection)
}

fn collect_solid_faces(file: &StepFile, solid: &StepInstance) -> Result<Vec<u64>, StepError> {
    let mut faces = Vec::new();
    let mut visited = HashSet::new();
    if let Some(record) = step_units::find_record(solid, "MANIFOLD_SOLID_BREP") {
        if record.parameters.len() < 2 {
            return Err(invalid_entity(
                solid.id,
                "MANIFOLD_SOLID_BREP expects a closed shell",
            ));
        }
        let shell = param_reference(&record.parameters[1], solid.id, "outer shell")?;
        collect_shell_faces(file, shell, &mut faces, &mut visited)?;
    } else if let Some(record) = step_units::find_record(solid, "BREP_WITH_VOIDS") {
        if record.parameters.len() < 2 {
            return Err(invalid_entity(
                solid.id,
                "BREP_WITH_VOIDS expects an outer shell",
            ));
        }
        let shell = param_reference(&record.parameters[1], solid.id, "outer shell")?;
        collect_shell_faces(file, shell, &mut faces, &mut visited)?;
        if let Some(params) = record.parameters.get(2) {
            if !matches!(params, Parameter::Omitted | Parameter::Derived) {
                for void_shell in param_reference_list(params, solid.id, "void shells")? {
                    collect_shell_faces(file, void_shell, &mut faces, &mut visited)?;
                }
            }
        }
    } else if let Some(record) = step_units::find_record(solid, "FACETED_BREP") {
        if record.parameters.len() < 2 {
            return Err(invalid_entity(
                solid.id,
                "FACETED_BREP expects a closed shell",
            ));
        }
        let shell = param_reference(&record.parameters[1], solid.id, "outer shell")?;
        collect_shell_faces(file, shell, &mut faces, &mut visited)?;
    } else if let Some(record) = step_units::find_record(solid, "SHELL_BASED_SURFACE_MODEL") {
        if record.parameters.len() < 2 {
            return Err(invalid_entity(
                solid.id,
                "SHELL_BASED_SURFACE_MODEL expects shells",
            ));
        }
        let shells_param = &record.parameters[1];
        if matches!(shells_param, Parameter::List(_)) {
            for shell in param_reference_list(shells_param, solid.id, "surface model shells")? {
                collect_shell_faces(file, shell, &mut faces, &mut visited)?;
            }
        } else if matches!(shells_param, Parameter::Omitted | Parameter::Derived) {
            // no shells
        } else {
            let shell = param_reference(shells_param, solid.id, "surface model shell")?;
            collect_shell_faces(file, shell, &mut faces, &mut visited)?;
        }
    }
    Ok(faces)
}

fn collect_shell_faces(
    file: &StepFile,
    shell_id: u64,
    faces: &mut Vec<u64>,
    visited: &mut HashSet<u64>,
) -> Result<(), StepError> {
    if !visited.insert(shell_id) {
        return Ok(());
    }
    let instance = instance_or_dangling(file, shell_id)?;
    if is_face_instance(instance) {
        push_unique(faces, shell_id);
        return Ok(());
    }
    for record in step_units::instance_records(instance) {
        if record.name == "CLOSED_SHELL" || record.name == "OPEN_SHELL" {
            if record.parameters.len() >= 2 {
                for face in param_reference_list(
                    &record.parameters[1],
                    shell_id,
                    "shell faces",
                )? {
                    let face_instance = instance_or_dangling(file, face)?;
                    if is_face_instance(face_instance) {
                        push_unique(faces, face);
                    } else if is_shell_instance(face_instance) {
                        collect_shell_faces(file, face, faces, visited)?;
                    }
                }
            }
        } else if record.name == "ORIENTED_CLOSED_SHELL" || record.name == "ORIENTED_OPEN_SHELL" {
            for parameter in &record.parameters {
                if let Parameter::Reference(reference) = parameter {
                    let target = instance_or_dangling(file, *reference)?;
                    if is_shell_instance(target) || is_face_instance(target) {
                        collect_shell_faces(file, *reference, faces, visited)?;
                    }
                } else if let Parameter::List(items) = parameter {
                    for item in items {
                        if let Parameter::Reference(reference) = item {
                            let target = instance_or_dangling(file, *reference)?;
                            if is_shell_instance(target) || is_face_instance(target) {
                                collect_shell_faces(file, *reference, faces, visited)?;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn is_solid_instance(instance: &StepInstance) -> bool {
    step_units::find_record(instance, "MANIFOLD_SOLID_BREP").is_some()
        || step_units::find_record(instance, "BREP_WITH_VOIDS").is_some()
        || step_units::find_record(instance, "FACETED_BREP").is_some()
        || step_units::find_record(instance, "SHELL_BASED_SURFACE_MODEL").is_some()
}

fn is_shell_instance(instance: &StepInstance) -> bool {
    step_units::find_record(instance, "CLOSED_SHELL").is_some()
        || step_units::find_record(instance, "OPEN_SHELL").is_some()
        || step_units::find_record(instance, "ORIENTED_CLOSED_SHELL").is_some()
        || step_units::find_record(instance, "ORIENTED_OPEN_SHELL").is_some()
}

fn is_face_instance(instance: &StepInstance) -> bool {
    step_units::find_record(instance, "ADVANCED_FACE").is_some()
        || step_units::find_record(instance, "FACE_SURFACE").is_some()
}

// ---------------------------------------------------------------------------
// Transformations and relationship resolution
// ---------------------------------------------------------------------------

fn parse_relationship_instance(
    file: &StepFile,
    relation_id: u64,
) -> Result<RelationshipRow, StepError> {
    let instance = instance_or_dangling(file, relation_id)?;
    let records = step_units::instance_records(instance);
    let rr = records
        .iter()
        .find(|record| record.name == "REPRESENTATION_RELATIONSHIP");
    let rrwt = records
        .iter()
        .find(|record| record.name == "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION");
    let shape_rr = records
        .iter()
        .find(|record| record.name == "SHAPE_REPRESENTATION_RELATIONSHIP");

    if let Some(rrwt) = rrwt {
        if let Some(rr) = rr {
            let (rep1, rep2) = parse_relationship_reps(rr, relation_id)?;
            let transformation = parse_relationship_transform(rrwt, relation_id)?;
            return Ok(RelationshipRow {
                rep1,
                rep2,
                transformation: Some(transformation),
            });
        }
        if records.len() == 1 {
            if rrwt.parameters.len() >= 5 {
                let rep1 = param_reference(&rrwt.parameters[2], relation_id, "rep_1")?;
                let rep2 = param_reference(&rrwt.parameters[3], relation_id, "rep_2")?;
                let transformation =
                    param_reference(&rrwt.parameters[4], relation_id, "transformation")?;
                return Ok(RelationshipRow {
                    rep1,
                    rep2,
                    transformation: Some(transformation),
                });
            }
            if rrwt.parameters.len() == 1 {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!(
                        "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION #{relation_id} needs a REPRESENTATION_RELATIONSHIP record for its representations"
                    ),
                )
                .with_entity(relation_id));
            }
        }
        return Err(invalid_entity(
            relation_id,
            "malformed REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION",
        ));
    }

    if let Some(rr) = rr {
        let (rep1, rep2) = parse_relationship_reps(rr, relation_id)?;
        return Ok(RelationshipRow {
            rep1,
            rep2,
            transformation: None,
        });
    }

    if let Some(shape_rr) = shape_rr {
        let (rep1, rep2) = parse_relationship_reps(shape_rr, relation_id)?;
        return Ok(RelationshipRow {
            rep1,
            rep2,
            transformation: None,
        });
    }

    Err(unsupported_instance(
        instance,
        "expected a representation relationship",
    ))
}

fn parse_relationship_reps(
    record: &Record,
    owner: u64,
) -> Result<(u64, u64), StepError> {
    let params = &record.parameters;
    if params.len() >= 4 {
        let rep1 = param_reference(&params[2], owner, "rep_1")?;
        let rep2 = param_reference(&params[3], owner, "rep_2")?;
        Ok((rep1, rep2))
    } else if params.len() == 2 {
        let rep1 = param_reference(&params[0], owner, "rep_1")?;
        let rep2 = param_reference(&params[1], owner, "rep_2")?;
        Ok((rep1, rep2))
    } else {
        Err(invalid_entity(
            owner,
            "representation relationship expects rep_1 and rep_2",
        ))
    }
}

fn parse_relationship_transform(record: &Record, owner: u64) -> Result<u64, StepError> {
    let params = &record.parameters;
    if params.len() == 1 {
        param_reference(&params[0], owner, "transformation_operator")
    } else if params.len() >= 5 {
        param_reference(&params[4], owner, "transformation_operator")
    } else {
        Err(invalid_entity(
            owner,
            "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION expects one transformation operator",
        ))
    }
}

fn relate_relationship(
    file: &StepFile,
    metadata: &StepMetadata,
    tables: &Tables,
    groups: &Groups,
    relation_id: u64,
    relationship: RelationshipRow,
    definitions: &[Definition],
    parent_def: usize,
    child_def: usize,
) -> Result<RigidTransform, StepError> {
    let rep1_group = group_of_representation(file, tables, groups, relationship.rep1)?;
    let rep2_group = group_of_representation(file, tables, groups, relationship.rep2)?;
    let parent_group = definitions[parent_def]
        .representations
        .first()
        .and_then(|rep| groups.find(*rep))
        .ok_or_else(|| invalid_entity(relation_id, "parent has no representation group"))?;
    let child_group = definitions[child_def]
        .representations
        .first()
        .and_then(|rep| groups.find(*rep))
        .ok_or_else(|| invalid_entity(relation_id, "child has no representation group"))?;
    let transformation_ref = relationship.transformation.ok_or_else(|| {
        StepError::new(
            STEP_UNSUPPORTED_ENTITY,
            format!("relationship #{relation_id} has no transformation"),
        )
        .with_entity(relation_id)
    })?;
    let placement = decode_transformation(file, metadata, transformation_ref)?;
    if rep1_group == child_group && rep2_group == parent_group {
        Ok(placement)
    } else if rep1_group == parent_group && rep2_group == child_group {
        Ok(placement.inverse())
    } else {
        Err(StepError::new(
            STEP_INVALID_ASSEMBLY,
            format!(
                "relationship #{relation_id} joins representations that do not belong to the placed product definitions"
            ),
        )
        .with_entity(relation_id))
    }
}

fn decode_transformation(
    file: &StepFile,
    metadata: &StepMetadata,
    transformation_id: u64,
) -> Result<RigidTransform, StepError> {
    let instance = instance_or_dangling(file, transformation_id)?;
    if let Some(record) = step_units::find_record(instance, "ITEM_DEFINED_TRANSFORMATION") {
        if record.parameters.len() < 2 {
            return Err(invalid_entity(
                transformation_id,
                "ITEM_DEFINED_TRANSFORMATION expects transform_item_1 and transform_item_2",
            ));
        }
        let item1 = param_reference(
            &record.parameters[record.parameters.len() - 2],
            transformation_id,
            "transform_item_1",
        )?;
        let item2 = param_reference(
            &record.parameters[record.parameters.len() - 1],
            transformation_id,
            "transform_item_2",
        )?;
        let origin = decode_placement_like(file, metadata, item1)?;
        let target = decode_placement_like(file, metadata, item2)?;
        return agreed_placement(origin, target, transformation_id);
    }
    decode_placement_like(file, metadata, transformation_id)
}

fn decode_placement_like(
    file: &StepFile,
    metadata: &StepMetadata,
    item_id: u64,
) -> Result<RigidTransform, StepError> {
    let instance = instance_or_dangling(file, item_id)?;
    match &instance.entity {
        Entity::Simple(record) => match record.name.as_str() {
            "AXIS2_PLACEMENT_3D" | "AXIS1_PLACEMENT_3D" => {
                let decoder = GeometryDecoder::new(file, metadata);
                let placement = decoder.decode_placement(item_id)?;
                Ok(RigidTransform::from_placement(&placement))
            }
            "CARTESIAN_TRANSFORMATION_OPERATOR_3D" => {
                parse_simple_operator(file, metadata, instance, record)
            }
            _ => Err(unsupported_instance(
                instance,
                "expected AXIS2_PLACEMENT_3D, CARTESIAN_TRANSFORMATION_OPERATOR_3D or ITEM_DEFINED_TRANSFORMATION",
            )),
        },
        Entity::Complex(records) => {
            if let Some(operator) = parse_complex_operator(file, metadata, instance, records)? {
                Ok(operator)
            } else {
                Err(unsupported_instance(
                    instance,
                    "expected a placement or transformation operator",
                ))
            }
        }
    }
}

fn parse_simple_operator(
    file: &StepFile,
    metadata: &StepMetadata,
    instance: &StepInstance,
    record: &Record,
) -> Result<RigidTransform, StepError> {
    let params = &record.parameters;
    if params.len() < 5 {
        return Err(invalid_entity(
            instance.id,
            "CARTESIAN_TRANSFORMATION_OPERATOR_3D expects axes, origin and scale",
        ));
    }
    let tail = &params[params.len() - 5..];
    operator_attributes(
        file,
        metadata,
        instance.id,
        &tail[0],
        &tail[1],
        &tail[2],
        &tail[3],
        &tail[4],
    )
}

fn parse_complex_operator(
    file: &StepFile,
    metadata: &StepMetadata,
    instance: &StepInstance,
    records: &[Record],
) -> Result<Option<RigidTransform>, StepError> {
    let cto = records
        .iter()
        .find(|record| record.name == "CARTESIAN_TRANSFORMATION_OPERATOR");
    let cto3d = records
        .iter()
        .find(|record| record.name == "CARTESIAN_TRANSFORMATION_OPERATOR_3D");
    if cto.is_none() && cto3d.is_none() {
        if records.iter().any(|record| {
            record
                .name
                .starts_with("CARTESIAN_TRANSFORMATION_OPERATOR")
        }) {
            return Err(unsupported_instance(
                instance,
                "incomplete CARTESIAN_TRANSFORMATION_OPERATOR complex instance",
            ));
        }
        return Ok(None);
    }
    let (Some(cto), Some(cto3d)) = (cto, cto3d) else {
        return Err(unsupported_instance(
            instance,
            "incomplete CARTESIAN_TRANSFORMATION_OPERATOR_3D complex instance",
        ));
    };
    if cto.parameters.len() != 4 || cto3d.parameters.len() != 1 {
        return Err(unsupported_instance(
            instance,
            "malformed CARTESIAN_TRANSFORMATION_OPERATOR_3D complex instance",
        ));
    }
    let transform = operator_attributes(
        file,
        metadata,
        instance.id,
        &cto.parameters[0],
        &cto.parameters[1],
        &cto.parameters[2],
        &cto.parameters[3],
        &cto3d.parameters[0],
    )?;
    Ok(Some(transform))
}

fn operator_attributes(
    file: &StepFile,
    metadata: &StepMetadata,
    owner: u64,
    axis1: &Parameter,
    axis2: &Parameter,
    origin: &Parameter,
    scale: &Parameter,
    axis3: &Parameter,
) -> Result<RigidTransform, StepError> {
    match scale {
        Parameter::Omitted | Parameter::Derived => {}
        Parameter::Number(value) if (*value - 1.0).abs() <= 1e-9 => {}
        Parameter::Number(_) => {
            return Err(StepError::new(
                STEP_UNSUPPORTED_ENTITY,
                format!("transformation #{owner} uses non-unit scaling"),
            )
            .with_entity(owner))
        }
        other => {
            if let Ok(value) = step_units::resolve_number(other)
                && (value - 1.0).abs() > 1e-9
            {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!("transformation #{owner} uses non-unit scaling"),
                )
                .with_entity(owner));
            } else if step_units::resolve_number(other).is_err() {
                return Err(invalid_entity(
                    owner,
                    "transformation scale is not a number",
                ));
            }
        }
    }

    let decoder = GeometryDecoder::new(file, metadata);
    let origin_id = param_reference(origin, owner, "local_origin")?;
    let origin_point = decoder.decode_point(origin_id)?;
    let axis1 = optional_direction(&decoder, axis1, owner, "axis1")?;
    let axis2 = optional_direction(&decoder, axis2, owner, "axis2")?;
    let axis3 = optional_direction(&decoder, axis3, owner, "axis3")?.unwrap_or([0.0, 0.0, 1.0]);
    let z = normalize(axis3)
        .ok_or_else(|| invalid_entity(owner, "operator axis3 has no direction"))?;
    let x = match axis1 {
        Some(axis1) => {
            let projected = subtract(axis1, scale_vector(z, dot(axis1, z)));
            normalize(projected)
                .ok_or_else(|| invalid_entity(owner, "operator axis1 is parallel to axis3"))?
        }
        None => {
            let candidate = if z[0].abs() < 1.0 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            let projected = subtract(candidate, scale_vector(z, dot(candidate, z)));
            normalize(projected)
                .ok_or_else(|| invalid_entity(owner, "operator has no derivable x axis"))?
        }
    };
    let y = match axis2 {
        Some(axis2) => {
            let projected = subtract(axis2, scale_vector(z, dot(axis2, z)));
            let perpendicular = subtract(projected, scale_vector(x, dot(projected, x)));
            normalize(perpendicular)
                .ok_or_else(|| invalid_entity(owner, "operator axis2 is parallel to axis1"))?
        }
        None => normalize(cross(z, x))
            .ok_or_else(|| invalid_entity(owner, "operator axes are degenerate"))?,
    };
    if dot(cross(x, y), z) <= 0.0 {
        return Err(StepError::new(
            STEP_UNSUPPORTED_ENTITY,
            format!("transformation #{owner} mirrors or scales the shape"),
        )
        .with_entity(owner));
    }
    Ok(RigidTransform::from_axes(origin_point, x, y, z))
}

fn optional_direction(
    decoder: &GeometryDecoder<'_>,
    parameter: &Parameter,
    owner: u64,
    what: &str,
) -> Result<Option<[f64; 3]>, StepError> {
    match parameter {
        Parameter::Omitted | Parameter::Derived => Ok(None),
        other => {
            let id = param_reference(other, owner, what)?;
            let direction = decoder.decode_direction(id)?;
            Ok(Some(direction.vector()))
        }
    }
}

fn agreed_placement(
    origin: RigidTransform,
    target: RigidTransform,
    entity: u64,
) -> Result<RigidTransform, StepError> {
    let standard = target.compose(&origin.inverse());
    let alternative = origin.inverse().compose(&target);
    if !standard.approx_eq(&alternative, 1e-6) {
        return Err(StepError::new(
            STEP_UNSUPPORTED_ENTITY,
            format!(
                "transformation #{entity} has an ambiguous non-identity origin placement"
            ),
        )
        .with_entity(entity));
    }
    Ok(standard)
}

fn normalize(vector: [f64; 3]) -> Option<[f64; 3]> {
    let length = dot(vector, vector).sqrt();
    if length.is_finite() && length > 0.0 {
        Some(scale_vector(vector, 1.0 / length))
    } else {
        None
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn subtract(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale_vector(a: [f64; 3], factor: f64) -> [f64; 3] {
    [a[0] * factor, a[1] * factor, a[2] * factor]
}

// ---------------------------------------------------------------------------
// Presentation colours, styles and layers
// ---------------------------------------------------------------------------

fn resolve_style_color(
    file: &StepFile,
    style_refs: &[u64],
) -> Result<Option<RgbColor>, StepError> {
    let mut visited = HashSet::new();
    for &style_ref in style_refs {
        let _ = instance_or_dangling(file, style_ref)?;
        if let Some(color) = walk_style_instance(file, style_ref, &mut visited, 0)? {
            return Ok(Some(color));
        }
    }
    Ok(None)
}

fn walk_style_instance(
    file: &StepFile,
    id: u64,
    visited: &mut HashSet<u64>,
    depth: usize,
) -> Result<Option<RgbColor>, StepError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(invalid_entity(
            id,
            "presentation style reference chain is too deep",
        ));
    }
    if !visited.insert(id) {
        return Ok(None);
    }
    let instance = instance_or_dangling(file, id)?;
    for record in step_units::instance_records(instance) {
        match record.name.as_str() {
            "COLOUR_RGB" => {
                return parse_colour_rgb(instance, record).map(Some);
            }
            "DRAUGHTING_PRE_DEFINED_COLOUR" => {
                return parse_predefined_colour(instance, record).map(Some);
            }
            name if is_known_style_entity(name) => {}
            other => {
                return Err(unsupported_instance(
                    instance,
                    &format!("unsupported presentation style entity {other}"),
                ))
            }
        }
        for parameter in &record.parameters {
            if let Some(color) =
                walk_style_parameter(file, parameter, visited, depth + 1)?
            {
                return Ok(Some(color));
            }
        }
    }
    Ok(None)
}

fn walk_style_parameter(
    file: &StepFile,
    parameter: &Parameter,
    visited: &mut HashSet<u64>,
    depth: usize,
) -> Result<Option<RgbColor>, StepError> {
    match parameter {
        Parameter::Reference(id) => walk_style_instance(file, *id, visited, depth),
        Parameter::List(items) => {
            for item in items {
                if let Some(color) = walk_style_parameter(file, item, visited, depth)? {
                    return Ok(Some(color));
                }
            }
            Ok(None)
        }
        Parameter::Typed { name, parameters } => {
            if name == "DRAUGHTING_PRE_DEFINED_COLOUR" {
                if let Some(parameter) = parameters.first() {
                    return parse_predefined_parameter(parameter).map(Some);
                }
                return Err(invalid_entity(
                    0,
                    "DRAUGHTING_PRE_DEFINED_COLOUR has no colour name",
                ));
            }
            if name == "COLOUR_RGB" && parameters.len() >= 3 {
                let start = parameters.len() - 3;
                let r = parse_color_component(&parameters[start])?;
                let g = parse_color_component(&parameters[start + 1])?;
                let b = parse_color_component(&parameters[start + 2])?;
                return Ok(Some(RgbColor::new(r, g, b)));
            }
            for inner in parameters {
                if let Some(color) = walk_style_parameter(file, inner, visited, depth)? {
                    return Ok(Some(color));
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn is_known_style_entity(name: &str) -> bool {
    matches!(
        name,
        "PRESENTATION_STYLE_ASSIGNMENT"
            | "SURFACE_STYLE_USAGE"
            | "SURFACE_SIDE_STYLE"
            | "SURFACE_STYLE_FILL_AREA"
            | "FILL_AREA_STYLE"
            | "FILL_AREA_STYLE_COLOUR"
            | "FILL_AREA_STYLE_TILES"
            | "FILL_AREA_STYLE_TILE"
            | "CURVE_STYLE"
            | "CURVE_STYLE_FONT"
            | "SURFACE_STYLE_BOUNDARY"
            | "SURFACE_STYLE_SILHOUETTE"
            | "SURFACE_STYLE_RENDERING"
            | "SURFACE_STYLE_REFLECTANCE"
            | "SURFACE_STYLE_TRANSPARENT"
            | "SURFACE_STYLE_PROPERTY"
            | "SURFACE_STYLE_PARAMETER"
            | "SURFACE_STYLE_SEGMENTATION"
            | "DRAUGHTING_PRE_DEFINED_CURVE_FONT"
            | "DRAUGHTING_PRE_DEFINED_TEXT_FONT"
            | "PRE_DEFINED_COLOUR"
    )
}

fn parse_colour_rgb(instance: &StepInstance, record: &Record) -> Result<RgbColor, StepError> {
    let params = &record.parameters;
    let start = if params.len() >= 4 {
        params.len() - 3
    } else if params.len() == 3 {
        0
    } else {
        return Err(invalid_entity(
            instance.id,
            "COLOUR_RGB expects red, green and blue components",
        ));
    };
    let r = parse_color_component(&params[start])?;
    let g = parse_color_component(&params[start + 1])?;
    let b = parse_color_component(&params[start + 2])?;
    Ok(RgbColor::new(r, g, b))
}

fn parse_color_component(parameter: &Parameter) -> Result<f64, StepError> {
    let value = step_units::resolve_number(parameter)
        .map_err(|_| invalid_entity(0, "colour component is not a number"))?;
    if !value.is_finite() {
        return Err(invalid_entity(0, "colour component is not finite"));
    }
    Ok(value)
}

fn parse_predefined_colour(
    instance: &StepInstance,
    record: &Record,
) -> Result<RgbColor, StepError> {
    let Some(parameter) = record.parameters.first() else {
        return Err(invalid_entity(
            instance.id,
            "DRAUGHTING_PRE_DEFINED_COLOUR expects a colour name",
        ));
    };
    parse_predefined_parameter(parameter).map_err(|error| {
        if error.code == STEP_INVALID_ASSEMBLY {
            if let Some(name) = parameter_name(parameter) {
                StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!(
                        "unsupported DRAUGHTING_PRE_DEFINED_COLOUR `{name}` on #{}",
                        instance.id
                    ),
                )
                .with_entity(instance.id)
            } else {
                error
            }
        } else {
            error
        }
    })
}

fn parameter_name(parameter: &Parameter) -> Option<String> {
    match parameter {
        Parameter::String(value) => Some(value.clone()),
        Parameter::Enumeration(value) => Some(value.clone()),
        Parameter::Typed { parameters, .. } => parameters.iter().find_map(parameter_name),
        _ => None,
    }
}

fn parse_predefined_parameter(parameter: &Parameter) -> Result<RgbColor, StepError> {
    let name = parameter_name(parameter)
        .ok_or_else(|| invalid_entity(0, "pre-defined colour has no name"))?;
    match name.trim().to_ascii_uppercase().as_str() {
        "RED" => Ok(RgbColor::new(1.0, 0.0, 0.0)),
        "GREEN" => Ok(RgbColor::new(0.0, 1.0, 0.0)),
        "BLUE" => Ok(RgbColor::new(0.0, 0.0, 1.0)),
        "YELLOW" => Ok(RgbColor::new(1.0, 1.0, 0.0)),
        "MAGENTA" => Ok(RgbColor::new(1.0, 0.0, 1.0)),
        "CYAN" => Ok(RgbColor::new(0.0, 1.0, 1.0)),
        "BLACK" => Ok(RgbColor::new(0.0, 0.0, 0.0)),
        "WHITE" => Ok(RgbColor::new(1.0, 1.0, 1.0)),
        _ => Err(invalid_entity(0, "unsupported pre-defined colour name")),
    }
}

fn classify_style_target(
    file: &StepFile,
    tables: &Tables,
    definitions: &[Definition],
    pd_to_def: &HashMap<u64, usize>,
    group_to_def: &HashMap<u64, usize>,
    groups: &Groups,
    target_id: u64,
) -> Result<StyleTarget, StepError> {
    let instance = instance_or_dangling(file, target_id)?;
    if is_face_instance(instance) {
        return Ok(StyleTarget::Face(target_id));
    }
    if is_solid_instance(instance) {
        return Ok(StyleTarget::Solid(target_id));
    }
    if step_units::find_record(instance, "NEXT_ASSEMBLY_USAGE_OCCURRENCE").is_some()
        || step_units::find_record(instance, "MAPPED_ITEM").is_some()
    {
        return Ok(StyleTarget::Instance(target_id));
    }
    if let Some(record) = step_units::find_record(instance, "PRODUCT_DEFINITION_SHAPE") {
        if record.parameters.len() < 3 {
            return Err(invalid_entity(
                target_id,
                "PRODUCT_DEFINITION_SHAPE expects a definition",
            ));
        }
        let definition_ref =
            param_reference(&record.parameters[2], target_id, "product definition shape")?;
        instance_or_dangling(file, definition_ref)?;
        if tables.nauos.contains_key(&definition_ref)
            || tables.mapped_items.contains_key(&definition_ref)
        {
            return Ok(StyleTarget::Instance(definition_ref));
        }
        if let Some(&index) = pd_to_def.get(&definition_ref) {
            return Ok(StyleTarget::Definition(index));
        }
        return Ok(StyleTarget::Other(target_id));
    }
    if step_units::find_record(instance, "PRODUCT_DEFINITION").is_some() {
        if let Some(&index) = pd_to_def.get(&target_id) {
            return Ok(StyleTarget::Definition(index));
        }
        return Ok(StyleTarget::Other(target_id));
    }
    if step_units::find_record(instance, "PRODUCT").is_some() {
        if let Some(index) = definitions
            .iter()
            .position(|definition| definition.product_id == Some(target_id))
        {
            return Ok(StyleTarget::Definition(index));
        }
        return Ok(StyleTarget::Other(target_id));
    }
    if let Some(kind) = simple_kind(instance)
        && is_shape_representation_name(kind)
    {
        if let Some(group) = groups.find(target_id)
            && let Some(&index) = group_to_def.get(&group)
        {
            return Ok(StyleTarget::Definition(index));
        }
        return Ok(StyleTarget::Other(target_id));
    }
    Ok(StyleTarget::Other(target_id))
}

// ---------------------------------------------------------------------------
// Occurrence and hierarchy walks
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ColorMaps {
    face: BTreeMap<u64, RgbColor>,
    solid: BTreeMap<u64, RgbColor>,
    instance: BTreeMap<u64, RgbColor>,
    definition: BTreeMap<usize, RgbColor>,
}

struct ResolvedColors {
    base: Option<RgbColor>,
    solids: Vec<OccurrenceSolid>,
    faces: Vec<OccurrenceFace>,
}

fn resolve_colors(
    def_idx: usize,
    definition: &Definition,
    occurrence_id: Option<u64>,
    colors: &ColorMaps,
) -> ResolvedColors {
    let instance_color = occurrence_id.and_then(|id| colors.instance.get(&id).copied());
    let definition_color = colors
        .definition
        .get(&def_idx)
        .copied()
        .or(definition.color);
    let solid_color = |solid_id: u64| {
        instance_color
            .or_else(|| colors.solid.get(&solid_id).copied())
            .or(definition_color)
    };
    let face_color = |face_id: u64, solid_id: Option<u64>| {
        instance_color
            .or_else(|| colors.face.get(&face_id).copied())
            .or_else(|| solid_id.and_then(|id| colors.solid.get(&id).copied()))
            .or(definition_color)
    };

    let mut solids = Vec::new();
    let mut faces = Vec::new();
    let mut covered_faces = BTreeSet::new();
    for &solid_id in &definition.solids {
        let color = solid_color(solid_id);
        solids.push(OccurrenceSolid {
            solid: solid_id,
            color,
        });
        if let Some(face_list) = definition.solid_faces.get(&solid_id) {
            for &face_id in face_list {
                if !covered_faces.insert(face_id) {
                    continue;
                }
                faces.push(OccurrenceFace {
                    face: face_id,
                    solid: Some(solid_id),
                    color: face_color(face_id, Some(solid_id)),
                });
            }
        }
    }
    for &face_id in &definition.faces {
        if !covered_faces.insert(face_id) {
            continue;
        }
        faces.push(OccurrenceFace {
            face: face_id,
            solid: None,
            color: face_color(face_id, None),
        });
    }

    let base = if instance_color.is_some() {
        instance_color
    } else {
        let uniform_solid_color = match solids.as_slice() {
            [] => None,
            [only] => only.color,
            many => {
                let first = many[0].color;
                if first.is_some()
                    && many.iter().all(|solid| match (solid.color, first) {
                        (Some(a), Some(b)) => color_close(a, b),
                        _ => false,
                    })
                {
                    first
                } else {
                    None
                }
            }
        };
        uniform_solid_color.or(definition_color)
    };

    ResolvedColors { base, solids, faces }
}

fn color_close(a: RgbColor, b: RgbColor) -> bool {
    (a.r - b.r).abs() <= 1e-12
        && (a.g - b.g).abs() <= 1e-12
        && (a.b - b.b).abs() <= 1e-12
}

#[allow(clippy::too_many_arguments)]
fn collect_occurrences(
    definitions: &[Definition],
    instances: &[Instance],
    colors: &ColorMaps,
    def_idx: usize,
    display_name: &str,
    occurrence_id: Option<u64>,
    local_transform: RigidTransform,
    world_transform: RigidTransform,
    path: &mut Vec<usize>,
    visiting: &mut BTreeSet<usize>,
    out: &mut Vec<Occurrence>,
) -> Result<(), StepError> {
    if !visiting.insert(def_idx) {
        let entity = occurrence_id
            .or(definitions[def_idx].product_definition_id)
            .or_else(|| definitions[def_idx].representations.first().copied())
            .unwrap_or(0);
        return Err(StepError::new(
            STEP_REFERENCE_CYCLE,
            format!("assembly definition #{def_idx} contains itself"),
        )
        .with_entity(entity));
    }
    if path.len() > MAX_NESTING_DEPTH {
        let entity = occurrence_id
            .or(definitions[def_idx].product_definition_id)
            .unwrap_or(0);
        return Err(StepError::new(
            STEP_INVALID_ASSEMBLY,
            format!("assembly nesting exceeds {MAX_NESTING_DEPTH} levels"),
        )
        .with_entity(entity));
    }
    let definition = &definitions[def_idx];
    let has_children = !definition.child_instances.is_empty();
    if !has_children || !definition.solids.is_empty() || !definition.faces.is_empty() {
        let resolved = resolve_colors(def_idx, definition, occurrence_id, colors);
        let instance_color =
            occurrence_id.and_then(|id| colors.instance.get(&id).copied());
        let id = occurrence_id
            .or(definition.product_definition_id)
            .or_else(|| definition.representations.first().copied())
            .unwrap_or(0);
        out.push(Occurrence {
            id,
            name: display_name.to_string(),
            product_name: definition.name.clone(),
            definition: def_idx,
            path: path.clone(),
            local_transform,
            transform: world_transform,
            color: resolved.base,
            instance_color,
            solids: resolved.solids,
            faces: resolved.faces,
        });
    }
    for &instance_index in &definition.child_instances {
        let instance = &instances[instance_index];
        let child_definition = &definitions[instance.child];
        let child_name = instance_display_name(instance, child_definition);
        let child_world = world_transform.compose(&instance.transform);
        path.push(instance_index);
        collect_occurrences(
            definitions,
            instances,
            colors,
            instance.child,
            &child_name,
            Some(instance.id),
            instance.transform,
            child_world,
            path,
            visiting,
            out,
        )?;
        path.pop();
    }
    visiting.remove(&def_idx);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn hierarchy_node(
    definitions: &[Definition],
    instances: &[Instance],
    colors: &ColorMaps,
    def_idx: usize,
    display_name: &str,
    instance_index: Option<usize>,
    local_transform: RigidTransform,
    visiting: &mut BTreeSet<usize>,
) -> Result<Value, StepError> {
    if !visiting.insert(def_idx) {
        let entity = instance_index
            .map(|index| instances[index].id)
            .or(definitions[def_idx].product_definition_id)
            .unwrap_or(0);
        return Err(StepError::new(
            STEP_REFERENCE_CYCLE,
            format!("assembly definition #{def_idx} contains itself"),
        )
        .with_entity(entity));
    }
    if visiting.len() > MAX_NESTING_DEPTH {
        return Err(StepError::new(
            STEP_INVALID_ASSEMBLY,
            "assembly hierarchy exceeds the nesting limit",
        ));
    }
    let definition = &definitions[def_idx];
    let leaf = definition.child_instances.is_empty();
    let occurrence_id = instance_index.map(|index| instances[index].id);
    let resolved = resolve_colors(def_idx, definition, occurrence_id, colors);

    let mut node = Map::new();
    node.insert("name".into(), Value::String(display_name.to_string()));
    node.insert("product".into(), Value::String(definition.name.clone()));
    node.insert(
        "kind".into(),
        Value::String(if leaf { "solid" } else { "assembly" }.into()),
    );
    if leaf {
        node.insert(
            "valid".into(),
            Value::Bool(
                !definition.solids.is_empty()
                    || !definition.faces.is_empty()
                    || !definition.representations.is_empty(),
            ),
        );
    }
    if let Some(color) = resolved.base {
        node.insert("color".into(), color_json(color));
    }
    if let Some(index) = instance_index {
        let instance = &instances[index];
        node.insert(
            "location".into(),
            json!(local_transform.translation()),
        );
        node.insert("transform".into(), local_transform.to_json());
        node.insert("occurrence_id".into(), json!(instance.id));
    }
    if !leaf {
        let mut children = Vec::with_capacity(definition.child_instances.len());
        for &child_index in &definition.child_instances {
            let instance = &instances[child_index];
            let child_definition = &definitions[instance.child];
            let child_name = instance_display_name(instance, child_definition);
            children.push(hierarchy_node(
                definitions,
                instances,
                colors,
                instance.child,
                &child_name,
                Some(child_index),
                instance.transform,
                visiting,
            )?);
        }
        node.insert("children".into(), Value::Array(children));
    }
    visiting.remove(&def_idx);
    Ok(Value::Object(node))
}

fn root_display_names(definitions: &[Definition], roots: &[usize]) -> Vec<String> {
    let total = roots.len();
    roots
        .iter()
        .enumerate()
        .map(|(position, &index)| {
            let definition = &definitions[index];
            if !definition.name.is_empty() {
                definition.name.clone()
            } else if total == 1 {
                "imported".into()
            } else {
                format!("part_{}", position + 1)
            }
        })
        .collect()
}

fn instance_display_name(instance: &Instance, definition: &Definition) -> String {
    if !instance.name.is_empty() {
        instance.name.clone()
    } else if !definition.name.is_empty() {
        definition.name.clone()
    } else if !instance.label.is_empty() {
        instance.label.clone()
    } else {
        format!("part_{}", instance.id)
    }
}

fn asset_stem(asset: &str) -> Option<&str> {
    let file_name = asset.rsplit(['/', '\\']).next()?;
    let stem = file_name
        .strip_suffix(".step")
        .or_else(|| file_name.strip_suffix(".STEP"))
        .or_else(|| file_name.rsplit_once('.').map(|(stem, _)| stem))
        .unwrap_or(file_name);
    (!stem.is_empty()).then_some(stem)
}

// ---------------------------------------------------------------------------
// Union-find for identity representation relationships
// ---------------------------------------------------------------------------

struct Groups {
    parent: HashMap<u64, u64>,
}

impl Groups {
    fn new(ids: impl IntoIterator<Item = u64>) -> Self {
        let mut parent = HashMap::new();
        for id in ids {
            parent.entry(id).or_insert(id);
        }
        Self { parent }
    }

    fn find(&self, mut id: u64) -> Option<u64> {
        if !self.parent.contains_key(&id) {
            return None;
        }
        while let Some(&up) = self.parent.get(&id) {
            if up == id {
                return Some(id);
            }
            id = up;
        }
        Some(id)
    }

    fn union(&mut self, a: u64, b: u64) {
        if let (Some(mut root_a), Some(mut root_b)) = (self.find(a), self.find(b)) {
            while self.parent[&root_a] != root_a {
                root_a = self.parent[&root_a];
            }
            while self.parent[&root_b] != root_b {
                root_b = self.parent[&root_b];
            }
            if root_a != root_b {
                let (small, large) = if root_a < root_b {
                    (root_a, root_b)
                } else {
                    (root_b, root_a)
                };
                self.parent.insert(large, small);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Parameter helpers and errors
// ---------------------------------------------------------------------------

fn instance_or_dangling<'a>(file: &'a StepFile, id: u64) -> Result<&'a StepInstance, StepError> {
    file.instance(id).ok_or_else(|| dangling(id))
}

fn dangling(id: u64) -> StepError {
    StepError::new(
        STEP_DANGLING_REFERENCE,
        format!("instance #{id} is not defined"),
    )
    .with_entity(id)
}

fn invalid_entity(id: u64, detail: impl Into<String>) -> StepError {
    let detail = detail.into();
    let message = if id == 0 {
        detail
    } else {
        format!("invalid assembly entity #{id}: {detail}")
    };
    let error = StepError::new(STEP_INVALID_ASSEMBLY, message);
    if id == 0 {
        error
    } else {
        error.with_entity(id)
    }
}

fn unsupported_instance(instance: &StepInstance, detail: &str) -> StepError {
    let label = entity_label(instance);
    StepError::new(
        STEP_UNSUPPORTED_ENTITY,
        format!(
            "unsupported assembly entity {label} #{}: {detail}",
            instance.id
        ),
    )
    .with_entity(instance.id)
}

fn entity_label(instance: &StepInstance) -> String {
    match &instance.entity {
        Entity::Simple(record) => record.name.clone(),
        Entity::Complex(records) => records
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>()
            .join("+"),
    }
}

fn simple_kind(instance: &StepInstance) -> Option<&str> {
    match &instance.entity {
        Entity::Simple(record) => Some(record.name.as_str()),
        Entity::Complex(_) => None,
    }
}

fn param_reference(parameter: &Parameter, owner: u64, what: &str) -> Result<u64, StepError> {
    match parameter {
        Parameter::Reference(id) => Ok(*id),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            param_reference(&parameters[0], owner, what)
        }
        other => Err(invalid_entity(
            owner,
            format!("{what} expects #id reference, found {}", describe_parameter(other)),
        )),
    }
}

fn param_reference_list(
    parameter: &Parameter,
    owner: u64,
    what: &str,
) -> Result<Vec<u64>, StepError> {
    match parameter {
        Parameter::List(items) => items
            .iter()
            .map(|item| param_reference(item, owner, what))
            .collect(),
        Parameter::Omitted | Parameter::Derived => Ok(Vec::new()),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            param_reference_list(&parameters[0], owner, what)
        }
        other => Err(invalid_entity(
            owner,
            format!("{what} expects a list of references, found {}", describe_parameter(other)),
        )),
    }
}

fn param_string_lenient(
    parameter: &Parameter,
    owner: u64,
    what: &str,
) -> Result<String, StepError> {
    match parameter {
        Parameter::String(value) => Ok(value.clone()),
        Parameter::Omitted | Parameter::Derived => Ok(String::new()),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            param_string_lenient(&parameters[0], owner, what)
        }
        other => Err(invalid_entity(
            owner,
            format!("{what} expects a string, found {}", describe_parameter(other)),
        )),
    }
}

fn describe_parameter(parameter: &Parameter) -> &'static str {
    match parameter {
        Parameter::Omitted => "$",
        Parameter::Derived => "*",
        Parameter::Number(_) => "number",
        Parameter::String(_) => "string",
        Parameter::Enumeration(_) => "enumeration",
        Parameter::Reference(_) => "reference",
        Parameter::List(_) => "list",
        Parameter::Typed { .. } => "typed parameter",
    }
}

fn push_unique(values: &mut Vec<u64>, value: u64) {
    if !values.contains(&value) {
        values.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMON: &str = "\
#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );
#4 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );
#5 = AXIS2_PLACEMENT_3D('',#6,#7,#8);
#6 = CARTESIAN_POINT('',(0.,0.,0.));
#7 = DIRECTION('',(0.,0.,1.));
#8 = DIRECTION('',(1.,0.,0.));
";

    const SHARED_PART: &str = "\
#40 = PRODUCT('part:bolt','shared bolt','',());
#41 = PRODUCT_DEFINITION_FORMATION('','',#40);
#42 = PRODUCT_DEFINITION('design','',#41,#4);
#43 = PRODUCT_DEFINITION_SHAPE('','',#42);
#44 = SHAPE_DEFINITION_REPRESENTATION(#43,#50);
#50 = ADVANCED_BREP_SHAPE_REPRESENTATION('bolt',(#5,#20),#4);
#20 = MANIFOLD_SOLID_BREP('bolt solid',#21);
#21 = CLOSED_SHELL('',(#30,#31));
#30 = ADVANCED_FACE('top',(),#32,.T.);
#31 = ADVANCED_FACE('side',(),#33,.T.);
#32 = PLANE('',#5);
#33 = PLANE('',#5);
";

    const ROOT_TWO_INSTANCES: &str = "\
#100 = PRODUCT('part:assy','root assembly','',());
#101 = PRODUCT_DEFINITION_FORMATION('','',#100);
#102 = PRODUCT_DEFINITION('design','',#101,#4);
#103 = PRODUCT_DEFINITION_SHAPE('','',#102);
#104 = SHAPE_DEFINITION_REPRESENTATION(#103,#110);
#110 = SHAPE_REPRESENTATION('root assembly',(#5,#150,#160),#4);
#150 = AXIS2_PLACEMENT_3D('',#151,#7,#8);
#151 = CARTESIAN_POINT('',(10.,0.,0.));
#160 = AXIS2_PLACEMENT_3D('',#161,#7,#8);
#161 = CARTESIAN_POINT('',(0.,20.,0.));
#120 = NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','left bolt','',#102,#42,$);
#121 = PRODUCT_DEFINITION_SHAPE('Placement','',#120);
#122 = ITEM_DEFINED_TRANSFORMATION('','',#5,#150);
#123 = ( REPRESENTATION_RELATIONSHIP('','',#50,#110) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#122) SHAPE_REPRESENTATION_RELATIONSHIP() );
#124 = CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#123,#121);
#130 = NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','right bolt','',#102,#42,$);
#131 = PRODUCT_DEFINITION_SHAPE('Placement','',#130);
#132 = ITEM_DEFINED_TRANSFORMATION('','',#5,#160);
#133 = ( REPRESENTATION_RELATIONSHIP('','',#50,#110) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#132) SHAPE_REPRESENTATION_RELATIONSHIP() );
#134 = CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#133,#131);
";

    fn exchange(data: &str) -> String {
        format!(
            "ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('X1.5 assembly'),'2;1');\n\
FILE_NAME('assembly.step','2026-01-01T00:00:00',(''),(''),'Cadpad','Cadpad','');\n\
FILE_SCHEMA(('AUTOMOTIVE_DESIGN {{ 1 0 10303 214 1 1 1 1 }}'));\n\
ENDSEC;\n\
DATA;\n\
{data}\n\
ENDSEC;\n\
END-ISO-10303-21;\n"
        )
    }

    fn parse(data: &str) -> Result<StepAssembly, StepError> {
        StepAssembly::parse(exchange(data))
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9
    }

    fn point_close(a: [f64; 3], b: [f64; 3]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1]) && close(a[2], b[2])
    }

    #[test]
    fn two_instances_share_one_definition_and_keep_nauo_names() {
        let data = format!("{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}");
        let assembly = parse(&data).unwrap();

        assert_eq!(assembly.definitions.len(), 2);
        assert_eq!(assembly.roots.len(), 1);
        assert_eq!(assembly.roots[0], 1);
        assert_eq!(assembly.occurrences.len(), 2);
        assert_eq!(assembly.definitions[0].name, "shared bolt");
        assert_eq!(assembly.definitions[1].name, "root assembly");
        assert_eq!(
            assembly.definitions
                .iter()
                .filter(|definition| definition.name == "shared bolt")
                .count(),
            1
        );

        let left = &assembly.occurrences[0];
        let right = &assembly.occurrences[1];
        assert_eq!(left.name, "left bolt");
        assert_eq!(right.name, "right bolt");
        assert_eq!(left.product_name, "shared bolt");
        assert_eq!(right.product_name, "shared bolt");
        assert_eq!(left.definition, 0);
        assert_eq!(right.definition, 0);
        assert_eq!(left.path, vec![0]);
        assert_eq!(right.path, vec![1]);
        assert!(point_close(left.transform.apply_point([1.0, 2.0, 3.0]), [11.0, 2.0, 3.0]));
        assert!(point_close(
            right.transform.apply_point([1.0, 2.0, 3.0]),
            [1.0, 22.0, 3.0]
        ));
        assert_eq!(left.solids.len(), 1);
        assert_eq!(left.solids[0].solid, 20);
        assert_eq!(left.faces.len(), 2);
        assert_eq!(left.faces[0].face, 30);
        assert_eq!(left.faces[1].face, 31);

        let hierarchy = assembly.hierarchy_json();
        let roots = hierarchy.as_array().unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0]["name"], "root assembly");
        assert_eq!(roots[0]["kind"], "assembly");
        let children = roots[0]["children"].as_array().unwrap();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0]["name"], "left bolt");
        assert_eq!(children[1]["name"], "right bolt");
        assert_eq!(children[0]["kind"], "solid");
        assert_eq!(children[0]["valid"], true);
        assert_eq!(children[0]["location"], json!([10.0, 0.0, 0.0]));
        assert_eq!(children[1]["location"], json!([0.0, 20.0, 0.0]));
        assert_eq!(children[0]["product"], "shared bolt");

        let report = assembly
            .import_report(&ImportOptions::new().with_component("right bolt"))
            .unwrap();
        assert_eq!(report["imported_roots"], 1);
        assert_eq!(report["selected_component"], "right bolt");
        assert_eq!(report["imported_name"], "right bolt");
        assert_eq!(report["hierarchy"], hierarchy);
        let flat = report["occurrences"].as_array().unwrap();
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0]["name"], "left bolt");
        assert_eq!(
            flat[0]["transform"].as_array().unwrap()[0][3],
            json!(10.0)
        );
        assert_eq!(flat[1]["name"], "right bolt");

        let missing = assembly
            .import_report(&ImportOptions::new().with_component("nope"))
            .unwrap_err();
        assert_eq!(missing.code, STEP_ASSEMBLY_COMPONENT_NOT_FOUND);
    }

    #[test]
    fn nested_assembly_composes_rotated_and_translated_transforms() {
        let nested = "\
#150 = AXIS2_PLACEMENT_3D('',#151,#7,#152);
#151 = CARTESIAN_POINT('',(10.,0.,0.));
#152 = DIRECTION('',(0.,1.,0.));
#200 = PRODUCT('part:sub','sub assembly','',());
#201 = PRODUCT_DEFINITION_FORMATION('','',#200);
#202 = PRODUCT_DEFINITION('design','',#201,#4);
#203 = PRODUCT_DEFINITION_SHAPE('','',#202);
#204 = SHAPE_DEFINITION_REPRESENTATION(#203,#210);
#210 = SHAPE_REPRESENTATION('sub assembly',(#5,#250),#4);
#250 = AXIS2_PLACEMENT_3D('',#251,#7,#8);
#251 = CARTESIAN_POINT('',(2.,0.,0.));
#220 = NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','leaf in sub','',#202,#42,$);
#221 = PRODUCT_DEFINITION_SHAPE('Placement','',#220);
#222 = ITEM_DEFINED_TRANSFORMATION('','',#5,#250);
#223 = ( REPRESENTATION_RELATIONSHIP('','',#50,#210) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#222) SHAPE_REPRESENTATION_RELATIONSHIP() );
#224 = CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#223,#221);
#100 = PRODUCT('part:assy','root assembly','',());
#101 = PRODUCT_DEFINITION_FORMATION('','',#100);
#102 = PRODUCT_DEFINITION('design','',#101,#4);
#103 = PRODUCT_DEFINITION_SHAPE('','',#102);
#104 = SHAPE_DEFINITION_REPRESENTATION(#103,#110);
#110 = SHAPE_REPRESENTATION('root assembly',(#5,#150),#4);
#120 = NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','sub instance','',#102,#202,$);
#121 = PRODUCT_DEFINITION_SHAPE('Placement','',#120);
#122 = ITEM_DEFINED_TRANSFORMATION('','',#5,#150);
#123 = ( REPRESENTATION_RELATIONSHIP('','',#210,#110) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#122) SHAPE_REPRESENTATION_RELATIONSHIP() );
#124 = CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#123,#121);
";
        let data = format!("{COMMON}{SHARED_PART}{nested}");
        let assembly = parse(&data).unwrap();
        assert_eq!(assembly.definitions.len(), 3);
        assert_eq!(assembly.roots.len(), 1);
        assert_eq!(assembly.instances.len(), 2);
        assert_eq!(assembly.occurrences.len(), 1);

        let leaf = &assembly.occurrences[0];
        assert_eq!(leaf.name, "leaf in sub");
        assert_eq!(leaf.product_name, "shared bolt");
        assert_eq!(leaf.path, vec![0, 1]);
        assert_eq!(leaf.local_transform.translation(), [2.0, 0.0, 0.0]);
        // Root turns the subassembly by 90 degrees about Z at (10,0,0); the
        // leaf moves (2,0,0) in the subassembly frame to (10,2,0) in world.
        assert_eq!(leaf.transform.translation(), [10.0, 2.0, 0.0]);
        assert!(point_close(leaf.transform.apply_point([0.0, 0.0, 0.0]), [10.0, 2.0, 0.0]));
        assert!(point_close(leaf.transform.apply_point([1.0, 0.0, 0.0]), [10.0, 3.0, 0.0]));
        assert!(point_close(leaf.transform.apply_point([0.0, 1.0, 0.0]), [9.0, 2.0, 0.0]));
        assert!(close(leaf.transform.matrix[0][0], 0.0));
        assert!(close(leaf.transform.matrix[1][0], 1.0));
        assert!(close(leaf.transform.matrix[0][1], -1.0));
        assert!(close(leaf.transform.matrix[1][1], 0.0));

        let hierarchy = assembly.hierarchy_json();
        let root = &hierarchy[0];
        assert_eq!(root["name"], "root assembly");
        let sub = &root["children"][0];
        assert_eq!(sub["name"], "sub instance");
        assert_eq!(sub["kind"], "assembly");
        assert_eq!(sub["location"], json!([10.0, 0.0, 0.0]));
        let leaf_node = &sub["children"][0];
        assert_eq!(leaf_node["name"], "leaf in sub");
        assert_eq!(leaf_node["kind"], "solid");
        assert_eq!(leaf_node["location"], json!([2.0, 0.0, 0.0]));
    }

    #[test]
    fn mapped_item_instancing_shares_the_mapped_definition() {
        let mapped = "\
#100 = PRODUCT('part:assy','mapped root','',());
#101 = PRODUCT_DEFINITION_FORMATION('','',#100);
#102 = PRODUCT_DEFINITION('design','',#101,#4);
#103 = PRODUCT_DEFINITION_SHAPE('','',#102);
#104 = SHAPE_DEFINITION_REPRESENTATION(#103,#110);
#110 = SHAPE_REPRESENTATION('mapped root',(#5,#150,#160,#300,#301,#302),#4);
#150 = AXIS2_PLACEMENT_3D('',#151,#7,#8);
#151 = CARTESIAN_POINT('',(10.,0.,0.));
#160 = AXIS2_PLACEMENT_3D('',#161,#7,#152);
#161 = CARTESIAN_POINT('',(0.,20.,0.));
#152 = DIRECTION('',(0.,1.,0.));
#300 = REPRESENTATION_MAP(#5,#50);
#301 = MAPPED_ITEM('copy A',#300,#150);
#302 = MAPPED_ITEM('copy B',#300,#160);
";
        let data = format!("{COMMON}{SHARED_PART}{mapped}");
        let assembly = parse(&data).unwrap();
        assert_eq!(assembly.definitions.len(), 2);
        assert_eq!(assembly.instances.len(), 2);
        assert!(assembly
            .instances
            .iter()
            .all(|instance| instance.kind == InstanceKind::MappedItem));
        assert_eq!(assembly.roots.len(), 1);
        assert_eq!(assembly.occurrences.len(), 2);
        assert_eq!(assembly.occurrences[0].name, "copy A");
        assert_eq!(assembly.occurrences[1].name, "copy B");
        assert_eq!(assembly.occurrences[0].definition, 0);
        assert_eq!(assembly.occurrences[1].definition, 0);
        assert_eq!(assembly.occurrences[0].product_name, "shared bolt");
        assert!(point_close(
            assembly.occurrences[0].transform.apply_point([1.0, 0.0, 0.0]),
            [11.0, 0.0, 0.0]
        ));
        // The second target turns 90 degrees about Z at (0,20,0).
        assert!(point_close(
            assembly.occurrences[1].transform.apply_point([1.0, 0.0, 0.0]),
            [0.0, 21.0, 0.0]
        ));
        let hierarchy = assembly.hierarchy_json();
        let children = hierarchy[0]["children"].as_array().unwrap();
        assert_eq!(children[0]["name"], "copy A");
        assert_eq!(children[1]["name"], "copy B");
    }

    fn style_block(base: u64, color: &str) -> String {
        format!(
            "#{base} = PRESENTATION_STYLE_ASSIGNMENT((#{b1}));\n\
#{b1} = SURFACE_STYLE_USAGE(.BOTH.,#{b2});\n\
#{b2} = SURFACE_SIDE_STYLE('',(#{b3}));\n\
#{b3} = SURFACE_STYLE_FILL_AREA(#{b4});\n\
#{b4} = FILL_AREA_STYLE('',(#{b5}));\n\
#{b5} = FILL_AREA_STYLE_COLOUR('',{color});\n",
            b1 = base + 1,
            b2 = base + 2,
            b3 = base + 3,
            b4 = base + 4,
            b5 = base + 5,
        )
    }

    #[test]
    fn colours_at_face_solid_and_instance_level_with_overrides_and_layers() {
        let mut styles = String::new();
        // Solid #20: red via DRAUGHTING_PRE_DEFINED_COLOUR.
        styles.push_str("#607 = DRAUGHTING_PRE_DEFINED_COLOUR('red');\n");
        styles.push_str(&style_block(600, "#607"));
        styles.push_str("#620 = STYLED_ITEM('solid red',(#600),#20);\n");
        // Face #30: green.
        styles.push_str("#617 = COLOUR_RGB('',0.0,1.0,0.0);\n");
        styles.push_str(&style_block(610, "#617"));
        styles.push_str("#621 = STYLED_ITEM('face green',(#610),#30);\n");
        // Face #31: an overriding yellow style declared before its blue
        // baseline; the override still wins.
        styles.push_str("#977 = COLOUR_RGB('',1.0,1.0,0.0);\n");
        styles.push_str(&style_block(970, "#977"));
        styles.push_str("#960 = OVER_RIDING_STYLED_ITEM('face yellow',(#970),#31,#650);\n");
        styles.push_str("#647 = COLOUR_RGB('',0.0,0.0,1.0);\n");
        styles.push_str(&style_block(640, "#647"));
        styles.push_str("#650 = STYLED_ITEM('face blue',(#640),#31);\n");
        // Instance override for the left occurrence (#120): blue-grey.
        styles.push_str("#667 = COLOUR_RGB('',0.2,0.4,0.8);\n");
        styles.push_str(&style_block(660, "#667"));
        styles.push_str("#670 = STYLED_ITEM('left instance override',(#660),#120);\n");
        // Ignored layer.
        styles.push_str("#700 = PRESENTATION_LAYER_ASSIGNMENT('Hidden layer','ignored items',(#20,#30));\n");

        let data = format!("{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}{styles}");
        let assembly = parse(&data).unwrap();

        assert_eq!(assembly.layers.len(), 1);
        assert_eq!(assembly.layers[0].entity, 700);
        assert_eq!(assembly.layers[0].name, "Hidden layer");
        assert_eq!(assembly.layers[0].description, "ignored items");
        assert_eq!(assembly.layers[0].assigned_items, vec![20, 30]);

        let red = RgbColor::new(1.0, 0.0, 0.0);
        let green = RgbColor::new(0.0, 1.0, 0.0);
        let yellow = RgbColor::new(1.0, 1.0, 0.0);
        let blue_grey = RgbColor::new(0.2, 0.4, 0.8);
        assert_eq!(assembly.solid_colors.get(&20), Some(&red));
        assert_eq!(assembly.face_colors.get(&30), Some(&green));
        assert_eq!(assembly.face_colors.get(&31), Some(&yellow));
        assert_eq!(assembly.instance_colors.get(&120), Some(&blue_grey));
        assert!(assembly.styles.iter().any(|style| {
            style.styled_item == 960
                && style.overriding
                && style.overridden_styled_item == Some(650)
                && style.target == StyleTarget::Face(31)
                && style.color == yellow
        }));

        let left = &assembly.occurrences[0];
        let right = &assembly.occurrences[1];
        assert_eq!(left.name, "left bolt");
        assert_eq!(right.name, "right bolt");
        assert_eq!(left.color, Some(blue_grey));
        assert_eq!(right.color, Some(red));
        assert_eq!(left.solids[0].color, Some(blue_grey));
        assert_eq!(right.solids[0].color, Some(red));
        assert_eq!(left.faces[0].color, Some(blue_grey));
        assert_eq!(left.faces[1].color, Some(blue_grey));
        assert_eq!(right.faces[0].color, Some(green));
        assert_eq!(right.faces[1].color, Some(yellow));

        let hierarchy = assembly.hierarchy_json();
        let children = hierarchy[0]["children"].as_array().unwrap();
        assert_eq!(children[0]["color"], json!([0.2, 0.4, 0.8]));
        assert_eq!(children[1]["color"], json!([1.0, 0.0, 0.0]));

        let report = assembly.import_report(&ImportOptions::new()).unwrap();
        assert_eq!(report["layers"][0]["name"], "Hidden layer");
        assert_eq!(report["ignored_layers"], json!(["Hidden layer"]));
        assert_eq!(
            report["occurrences"][0]["faces"][1]["color"],
            json!([0.2, 0.4, 0.8])
        );
        assert_eq!(
            report["occurrences"][1]["faces"][1]["color"],
            json!([1.0, 1.0, 0.0])
        );
    }

    #[test]
    fn flat_two_root_products_report_roots_and_asset_stem_selection() {
        let second = "\
#70 = PRODUCT('part:pin','pin','',());
#71 = PRODUCT_DEFINITION_FORMATION('','',#70);
#72 = PRODUCT_DEFINITION('design','',#71,#4);
#73 = PRODUCT_DEFINITION_SHAPE('','',#72);
#74 = SHAPE_DEFINITION_REPRESENTATION(#73,#80);
#80 = ADVANCED_BREP_SHAPE_REPRESENTATION('pin',(#5,#60),#4);
#60 = MANIFOLD_SOLID_BREP('pin solid',#61);
#61 = CLOSED_SHELL('',(#62));
#62 = ADVANCED_FACE('pin face',(),#63,.T.);
#63 = PLANE('',#5);
";
        let data = format!("{COMMON}{SHARED_PART}{second}");
        let assembly = parse(&data).unwrap();
        assert_eq!(assembly.roots.len(), 2);
        assert_eq!(assembly.occurrences.len(), 2);
        let hierarchy = assembly.hierarchy_json();
        let roots = hierarchy.as_array().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0]["name"], "shared bolt");
        assert_eq!(roots[1]["name"], "pin");
        assert_eq!(roots[0]["location"], Value::Null);
        assert_eq!(roots[1]["location"], Value::Null);

        let report = assembly.import_report(&ImportOptions::new()).unwrap();
        assert_eq!(report["imported_roots"], 2);
        assert_eq!(report["imported_name"], "shared bolt");
        let asset_report = assembly
            .import_report(&ImportOptions::new().with_asset("assets/pin.step"))
            .unwrap();
        assert_eq!(asset_report["imported_name"], "pin");
        assert_eq!(asset_report["asset"], "assets/pin.step");
    }

    #[test]
    fn dangling_and_unsupported_assembly_references_fail_with_codes() {
        // Missing child product definition.
        let dangling_pd = format!("{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}")
            .replace("#102,#42,$);\n#121", "#102,#999,$);\n#121");
        let error = parse(&dangling_pd).unwrap_err();
        assert_eq!(error.code, STEP_DANGLING_REFERENCE);

        // Missing transform item.
        let dangling_transform = format!("{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}")
            .replace(
                "ITEM_DEFINED_TRANSFORMATION('','',#5,#150)",
                "ITEM_DEFINED_TRANSFORMATION('','',#5,#999)",
            );
        let error = parse(&dangling_transform).unwrap_err();
        assert_eq!(error.code, STEP_DANGLING_REFERENCE);

        // Unsupported transformation entity.
        let unsupported = format!(
            "{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}\n#140 = UNSUPPORTED_TRANSFORMATION('','',#5,#150);\n"
        )
        .replace(
            "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#122)",
            "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#140)",
        );
        let error = parse(&unsupported).unwrap_err();
        assert_eq!(error.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(error.entity, Some(140));
        assert!(error.message.contains("UNSUPPORTED_TRANSFORMATION"));
        assert!(error.message.contains("#140"));

        // Unsupported style entity referenced by a valid styled item.
        let unsupported_style = format!(
            "{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}\n#900 = UNKNOWN_STYLE('x');\n#901 = STYLED_ITEM('x',(#900),#20);\n"
        );
        let error = parse(&unsupported_style).unwrap_err();
        assert_eq!(error.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(error.entity, Some(900));
        assert!(error.message.contains("UNKNOWN_STYLE"));

        // Unknown pre-defined colour name.
        let bad_colour = format!(
            "{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}\n#910 = DRAUGHTING_PRE_DEFINED_COLOUR('chartreuse');\n#911 = PRESENTATION_STYLE_ASSIGNMENT((#912));\n#912 = SURFACE_STYLE_USAGE(.BOTH.,#913);\n#913 = SURFACE_SIDE_STYLE('',(#914));\n#914 = SURFACE_STYLE_FILL_AREA(#915);\n#915 = FILL_AREA_STYLE('',(#916));\n#916 = FILL_AREA_STYLE_COLOUR('',#910);\n#917 = STYLED_ITEM('bad colour',(#911),#20);\n"
        );
        let error = parse(&bad_colour).unwrap_err();
        assert_eq!(error.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(error.entity, Some(910));
        assert!(error.message.contains("chartreuse"));
    }

    #[test]
    fn reversed_relationship_orientation_reads_the_same_placement() {
        let data = format!("{COMMON}{SHARED_PART}{ROOT_TWO_INSTANCES}")
            .replace(
                "ITEM_DEFINED_TRANSFORMATION('','',#5,#150)",
                "ITEM_DEFINED_TRANSFORMATION('','',#150,#5)",
            )
            .replace(
                "REPRESENTATION_RELATIONSHIP('','',#50,#110)",
                "REPRESENTATION_RELATIONSHIP('','',#110,#50)",
            );
        // Replace only the first occurrence relationship; the second one has
        // the same text and was also reversed above, so both placements must
        // still read identically.
        let data = data.replace(
            "ITEM_DEFINED_TRANSFORMATION('','',#5,#160)",
            "ITEM_DEFINED_TRANSFORMATION('','',#160,#5)",
        );
        let assembly = parse(&data).unwrap();
        assert!(point_close(
            assembly.occurrences[0].transform.apply_point([1.0, 0.0, 0.0]),
            [11.0, 0.0, 0.0]
        ));
        assert!(point_close(
            assembly.occurrences[1].transform.apply_point([1.0, 0.0, 0.0]),
            [1.0, 20.0, 0.0]
        ));
    }
}
