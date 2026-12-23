//! Rigid transforms on managed STL mesh assets. Pure Rust — mesh-only projects
//! never spawn the Python worker, so edits run entirely in core.
use crate::{Core, Error, Job, Result, portable};
use glam::{DMat4, DQuat, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Native feature references for recorded mesh edits (plan I01, I04).
///
/// Every recorded mesh step is a native feature: the operation kind plus the
/// regions the user picked, each kept under the entity alias it was picked by
/// (`face:{index}` or `edge:{index}`) with a geometric signature of the surface
/// measured on the revision the edit started from. The signature lets the same
/// region be found again after the source mesh changes; when it matches more
/// than one surface the edit is not replayed blind and the region must be
/// picked again.
pub mod features {
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    /// Facet normal agreement a signature match needs (cosine).
    pub const NORMAL_DOT: f64 = 0.999;
    /// Largest centroid distance, in mm, that still counts as the same surface.
    pub const CENTER_MM: f64 = 0.5;
    /// Largest relative area difference that still counts as the same surface.
    pub const AREA_FRACTION: f64 = 0.05;

    /// Native kind of a recorded mesh step or operation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum MeshFeatureKind {
        TransformMesh,
        ContinuePlane,
        ContinueCylinder,
        RoundCorner,
        DropToPlane,
        RepairFolds,
        MoveEdge,
        LevelEnd,
        RemoveStep,
        ExtendFace,
        PythonStep,
        ReplaceOriginal,
        BuilderMerge,
        Legacy,
        Unknown,
    }

    impl MeshFeatureKind {
        /// Kind of a recorded step or operation `kind` string.
        pub fn of_kind(kind: &str) -> Self {
            match kind {
                "transform_mesh" => Self::TransformMesh,
                "continue_plane" => Self::ContinuePlane,
                "continue_cylinder" => Self::ContinueCylinder,
                "round_corner" => Self::RoundCorner,
                "drop_to_plane" => Self::DropToPlane,
                "repair_folds" => Self::RepairFolds,
                "move_edge" => Self::MoveEdge,
                "level_end" => Self::LevelEnd,
                "remove_step" => Self::RemoveStep,
                "extend_face" => Self::ExtendFace,
                "python_step" => Self::PythonStep,
                "replace_original" => Self::ReplaceOriginal,
                "builder_merge" => Self::BuilderMerge,
                "legacy" => Self::Legacy,
                _ => Self::Unknown,
            }
        }

        /// The recorded `kind` string of this feature.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::TransformMesh => "transform_mesh",
                Self::ContinuePlane => "continue_plane",
                Self::ContinueCylinder => "continue_cylinder",
                Self::RoundCorner => "round_corner",
                Self::DropToPlane => "drop_to_plane",
                Self::RepairFolds => "repair_folds",
                Self::MoveEdge => "move_edge",
                Self::LevelEnd => "level_end",
                Self::RemoveStep => "remove_step",
                Self::ExtendFace => "extend_face",
                Self::PythonStep => "python_step",
                Self::ReplaceOriginal => "replace_original",
                Self::BuilderMerge => "builder_merge",
                Self::Legacy => "legacy",
                Self::Unknown => "unknown",
            }
        }
    }

    /// What part of the picked geometry a region names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum RegionRole {
        /// The picked face: the surface the edit changes.
        Face,
        /// The picked edge.
        Edge,
        /// The reference plane of a cut or a step projection.
        Plane,
        /// The face or edge the edit stops at.
        Stop,
        /// The face or edge the edit is levelled with.
        LevelWith,
        /// The side of a step that stays unchanged.
        Keep,
    }

    /// True for the `face:{index}` and `edge:{index}` entity aliases of a
    /// published STL. Aliases keep this form; a signature never replaces one.
    pub fn valid_alias(alias: &str) -> bool {
        alias.split_once(':').is_some_and(|(kind, index)| {
            matches!(kind, "face" | "edge")
                && !index.is_empty()
                && index.bytes().all(|byte| byte.is_ascii_digit())
        })
    }

    /// Geometric signature of a picked surface, persisted with the step.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MeshRegionSignature {
        pub area_mm2: f64,
        pub center_mm: [f64; 3],
        pub normal: [f64; 3],
        pub bounds_min_mm: [f64; 3],
        pub bounds_max_mm: [f64; 3],
    }

    impl MeshRegionSignature {
        /// Signature of a face from one entity of a published `inspect` reply,
        /// or `None` when the reply carries no finite measurement of it.
        pub fn of_face(entity: &Value) -> Option<Self> {
            let signature = Self {
                area_mm2: entity["area"].as_f64()?,
                center_mm: vector(&entity["center"])?,
                normal: vector(&entity["normal"])?,
                bounds_min_mm: vector(&entity["bounds"]["min"])?,
                bounds_max_mm: vector(&entity["bounds"]["max"])?,
            };
            let finite = signature.area_mm2.is_finite()
                && [
                    signature.center_mm,
                    signature.normal,
                    signature.bounds_min_mm,
                    signature.bounds_max_mm,
                ]
                .iter()
                .all(|value| finite(*value));
            finite.then_some(signature)
        }

        /// True when `other` is the same surface: the normal agrees to
        /// [`NORMAL_DOT`], the centroid lies within [`CENTER_MM`] and the area
        /// within [`AREA_FRACTION`].
        pub fn matches(&self, other: &Self) -> bool {
            let area = self.area_mm2.abs().max(other.area_mm2.abs()).max(1e-12);
            dot(unit(self.normal), unit(other.normal)) >= NORMAL_DOT
                && distance(self.center_mm, other.center_mm) <= CENTER_MM
                && (self.area_mm2 - other.area_mm2).abs() <= AREA_FRACTION * area
        }
    }

    /// One region a recorded step acted on.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MeshRegionReference {
        /// Entity id the user picked, such as `face:12`. Absent for a point an
        /// operation recorded without a pick and for migrated legacy steps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub alias: Option<String>,
        pub role: RegionRole,
        pub point_mm: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub normal: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub signature: Option<MeshRegionSignature>,
    }

    /// A pick a staged edit was built from: the selected entity and, for a
    /// face, the signature measured on the revision the edit started from.
    #[derive(Clone, Debug, PartialEq)]
    pub struct MeshPick {
        pub alias: String,
        pub signature: Option<MeshRegionSignature>,
    }

    /// The native feature a recorded step is.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    pub struct NativeMeshFeature {
        pub index: usize,
        pub step_kind: String,
        pub kind: MeshFeatureKind,
        pub regions: Vec<MeshRegionReference>,
    }

    /// A face of the changed source mesh a region can be remapped onto.
    #[derive(Clone, Debug, PartialEq)]
    pub struct MeshFaceSample {
        pub alias: String,
        pub signature: MeshRegionSignature,
    }

    impl MeshFaceSample {
        /// Samples from the entities of a published `inspect` reply. Entities
        /// without a `face:{index}` alias or a finite measurement are skipped.
        pub fn from_inspect(reply: &Value) -> Vec<Self> {
            reply["entities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entity| {
                    let alias = entity["reference"]["entity_id"].as_str()?;
                    let signature = MeshRegionSignature::of_face(entity)?;
                    valid_alias(alias).then(|| Self {
                        alias: alias.to_owned(),
                        signature,
                    })
                })
                .collect()
        }
    }

    /// Where a persisted region lands on a changed source mesh.
    #[derive(Clone, Debug, PartialEq)]
    pub enum MeshRegionRemap {
        /// Exactly one surface matches; the region now names it.
        Unique(MeshRegionReference),
        /// Several surfaces match; the region has to be picked again.
        Ambiguous { candidates: Vec<String> },
        /// Nothing matches; the region has to be picked again.
        Missing,
    }

    fn finite(value: [f64; 3]) -> bool {
        value.iter().all(|axis| axis.is_finite())
    }

    fn vector(value: &Value) -> Option<[f64; 3]> {
        let items = value.as_array()?;
        let point: [f64; 3] =
            std::array::from_fn(|axis| items.get(axis).and_then(Value::as_f64).unwrap_or(f64::NAN));
        finite(point).then_some(point)
    }

    fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
        (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f64>().sqrt()
    }

    fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
        (0..3).map(|axis| a[axis] * b[axis]).sum()
    }

    fn unit(value: [f64; 3]) -> [f64; 3] {
        let length = dot(value, value).sqrt();
        if length > 0.0 {
            value.map(|axis| axis / length)
        } else {
            [0.0; 3]
        }
    }

    fn region(
        role: RegionRole,
        point: Option<[f64; 3]>,
        normal: Option<[f64; 3]>,
    ) -> Option<MeshRegionReference> {
        Some(MeshRegionReference {
            alias: None,
            role,
            point_mm: point.filter(|at| finite(*at))?,
            normal: normal.filter(|value| finite(*value)),
            signature: None,
        })
    }

    /// The region a level or edge target names, if it names a place on the mesh.
    fn target_region(role: RegionRole, target: &Value) -> Option<MeshRegionReference> {
        match target["to"].as_str()? {
            "face" | "plane" => region(
                role,
                vector(&target["point"]),
                vector(&target["normal"]),
            ),
            "edge" => region(role, vector(&target["start"]), None),
            "point" => region(role, vector(&target["point"]), None),
            _ => None,
        }
    }

    /// The regions one recorded operation names, in the order it reads them.
    pub fn operation_regions(operation: &Value) -> Vec<MeshRegionReference> {
        let kind = operation["kind"].as_str().unwrap_or_default();
        let at = |key: &str| vector(&operation[key]);
        let mut regions: Vec<MeshRegionReference> = Vec::new();
        match kind {
            "continue_plane" => regions.extend(region(
                RegionRole::Plane,
                at("plane_point"),
                at("plane_normal"),
            )),
            "continue_cylinder" | "round_corner" => regions.extend(region(
                RegionRole::Face,
                at("region_point"),
                at("region_normal"),
            )),
            "drop_to_plane" => regions.extend(region(
                RegionRole::Face,
                at("region_point"),
                at("plane_normal"),
            )),
            "level_end" | "remove_step" | "extend_face" => regions.extend(region(
                RegionRole::Face,
                at("face_point"),
                at("face_normal"),
            )),
            "move_edge" => regions.extend(region(RegionRole::Edge, at("edge_start"), None)),
            _ => {}
        }
        match kind {
            "level_end" => regions.extend(target_region(RegionRole::Stop, &operation["target"])),
            "extend_face" => {
                regions.extend(target_region(RegionRole::Stop, &operation["stop"]));
                regions.extend(target_region(
                    RegionRole::LevelWith,
                    &operation["level_with"],
                ));
            }
            "remove_step" => regions.extend(region(RegionRole::Keep, at("keep_point"), None)),
            "move_edge" => regions.extend(target_region(RegionRole::Stop, &operation["target"])),
            _ => {}
        }
        regions
    }

    /// Regions of every recorded operation, aliases absent.
    pub fn regions_of_operations(operations: &Value) -> Vec<MeshRegionReference> {
        regions_with_picks(operations, &[])
    }

    /// Regions of every recorded operation, each operation's own pick carrying
    /// the alias and signature it was staged from.
    pub fn regions_with_picks(
        operations: &Value,
        picks: &[Option<MeshPick>],
    ) -> Vec<MeshRegionReference> {
        let mut regions_out = Vec::new();
        let operations = operations.as_array().map(Vec::as_slice).unwrap_or(&[]);
        for (index, operation) in operations.iter().enumerate() {
            let mut regions = operation_regions(operation);
            if let Some(pick) = picks.get(index).and_then(Option::as_ref)
                && let Some(first) = regions.first_mut()
                && valid_alias(&pick.alias)
                && matches!(first.role, RegionRole::Face | RegionRole::Edge | RegionRole::Plane)
            {
                first.alias = Some(pick.alias.clone());
                first.signature = pick.signature.clone();
            }
            regions_out.extend(regions);
        }
        regions_out
    }

    /// The native feature of one entry of a mesh edit record's `steps` array.
    /// Regions the record did not persist are derived from its operations.
    pub fn feature_of_step(index: usize, step: &Value) -> NativeMeshFeature {
        let step_kind = step["kind"].as_str().unwrap_or_default().to_owned();
        let operations = step.get("operations").cloned().unwrap_or(Value::Null);
        let persisted: Vec<MeshRegionReference> = step["regions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|region| serde_json::from_value(region.clone()).ok())
            .collect();
        let regions = if persisted.is_empty() {
            regions_of_operations(&operations)
        } else {
            persisted
        };
        let kind = match step_kind.as_str() {
            "mesh_edit" => operations
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .find(|operation| operation["kind"] != "repair_folds")
                .or(operations.as_array().and_then(|ops| ops.first()))
                .map(|operation| MeshFeatureKind::of_kind(operation["kind"].as_str().unwrap_or_default()))
                .unwrap_or(MeshFeatureKind::Unknown),
            other => MeshFeatureKind::of_kind(other),
        };
        NativeMeshFeature {
            index,
            step_kind,
            kind,
            regions,
        }
    }

    /// Every recorded step of one mesh edit record as a native feature, oldest
    /// first. `steps` is the record's `steps` array from the saved manifest.
    pub fn features_of_steps(steps: &Value) -> Vec<NativeMeshFeature> {
        steps
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(index, step)| feature_of_step(index, step))
            .collect()
    }

    /// Remap one region onto the faces of a changed source mesh, by its
    /// signature when it has one and by its point and normal otherwise. An
    /// edge region has no face signature, so it only remaps from a point.
    pub fn remap_region(
        region: &MeshRegionReference,
        faces: &[MeshFaceSample],
    ) -> MeshRegionRemap {
        let point = region.point_mm;
        let normal = region.normal.map(unit).unwrap_or([0.0; 3]);
        let matches: Vec<&MeshFaceSample> = faces
            .iter()
            .filter(|face| match &region.signature {
                Some(signature) => signature.matches(&face.signature),
                None => {
                    distance(point, face.signature.center_mm) <= CENTER_MM
                        && (normal == [0.0; 3]
                            || dot(normal, unit(face.signature.normal)) >= NORMAL_DOT)
                }
            })
            .collect();
        match matches.as_slice() {
            [] => MeshRegionRemap::Missing,
            [only] => {
                let mut remapped = region.clone();
                remapped.alias = Some(only.alias.clone());
                remapped.signature = Some(only.signature.clone());
                MeshRegionRemap::Unique(remapped)
            }
            many => MeshRegionRemap::Ambiguous {
                candidates: many.iter().map(|face| face.alias.clone()).collect(),
            },
        }
    }

    /// Remap every region of a feature onto a changed source mesh.
    pub fn remap_feature(
        feature: &NativeMeshFeature,
        faces: &[MeshFaceSample],
    ) -> Vec<MeshRegionRemap> {
        feature
            .regions
            .iter()
            .map(|region| remap_region(region, faces))
            .collect()
    }

    /// True when any region needs a fresh pick: an ambiguous or a missing match.
    pub fn requires_reselection(remaps: &[MeshRegionRemap]) -> bool {
        remaps
            .iter()
            .any(|remap| !matches!(remap, MeshRegionRemap::Unique(_)))
    }

    /// The aliases a set of remaps resolved to, when every region resolved
    /// uniquely. `None` while a region still needs a pick.
    pub fn remapped_aliases(remaps: &[MeshRegionRemap]) -> Option<Vec<String>> {
        remaps
            .iter()
            .map(|remap| match remap {
                MeshRegionRemap::Unique(region) => region.alias.clone(),
                _ => None,
            })
            .collect()
    }
}

/// Boolean operations across mesh bodies: the candidate study that has to run
/// before a library is selected (plan I05) and the rules mixed solid/mesh
/// operations follow (plan I06).
///
/// No mesh boolean kernel is selected or linked yet. Until the study below is
/// run and recorded, a request to combine two mesh bodies has no
/// implementation: `inspect` answers `UNSUPPORTED_OPERATION` for mesh volume
/// interference, and the only mesh operations that exist act on one body at a
/// time (`stage_mesh_edit`, `make_mesh_flush`, `move_mesh_edge`,
/// `remove_mesh_step`, `extend_mesh_face`, `transform_mesh`).
pub mod boolean {
    use serde::{Deserialize, Serialize};

    /// One candidate boolean library for triangle meshes.
    #[derive(Clone, Copy, Debug)]
    pub struct BooleanCandidate {
        pub name: &'static str,
        pub license: &'static str,
        pub packaging: &'static str,
        pub interface: &'static str,
        /// What is known about robustness, and what still has to be measured.
        pub robustness: &'static str,
        /// What is known about output fidelity, and what a library cannot preserve.
        pub fidelity: &'static str,
        /// What is known about speed, and whether it was measured on these fixtures.
        pub speed: &'static str,
        pub provenance: &'static str,
    }

    /// One capability to measure before choosing a library: the fixture it runs
    /// on, what Cadpad does with that fixture today and what the library owes.
    #[derive(Clone, Copy, Debug)]
    pub struct BooleanCapability {
        pub id: &'static str,
        pub fixture: &'static str,
        pub today: &'static str,
        pub required: &'static str,
    }

    /// The study a boolean selection has to cite: question, method, candidates,
    /// the capabilities measured today and the decision it supports.
    #[derive(Clone, Copy, Debug)]
    pub struct BooleanLibraryStudy {
        pub question: &'static str,
        pub method: &'static [&'static str],
        pub candidates: &'static [BooleanCandidate],
        pub capabilities: &'static [BooleanCapability],
        pub decision: &'static str,
    }

    /// Candidate libraries. Licences are recorded as published by each project;
    /// the packaging column is why a candidate is or is not shippable in the
    /// native app without Python or Node at runtime.
    pub const CANDIDATES: &[BooleanCandidate] = &[
        BooleanCandidate {
            name: "manifold",
            license: "Apache-2.0",
            packaging: "C++ library with Rust bindings and a Python wheel; the wheel is already a worker dependency, the C++ core is what a native build would link",
            interface: "indexed triangle mesh in, guaranteed-manifold triangle mesh out",
            robustness: "claims exact predicates and manifold output by construction; not measured on this repository's fixtures",
            fidelity: "keeps triangle boundaries; no B-rep output",
            speed: "not measured on these fixtures; project notes report fast deterministic booleans on closed manifold meshes",
            provenance: "elalish/manifold",
        },
        BooleanCandidate {
            name: "cgal-nef-polyhedron",
            license: "GPL-3.0-or-later or commercial",
            packaging: "C++ header and library, heavy compile; GPL forbids shipping inside the closed app without the commercial licence",
            interface: "Nef polyhedra and polygon soups, exact arithmetic",
            robustness: "strongest exactness claim of the candidates; not measured here",
            fidelity: "exact, but vertices are re-computed and can move off the input planes",
            speed: "not measured on these fixtures; exact predicates are slower than floating-point booleans",
            provenance: "CGAL",
        },
        BooleanCandidate {
            name: "opencascade-brep",
            license: "LGPL-2.1 with OCCT exception",
            packaging: "previously linked in the OCCT worker for STEP and B-rep work; removed from the shipped candidate kernel",
            interface: "BRepAlgoAPI on B-rep solids; triangle meshes are tessellated B-reps, not shells",
            robustness: "mature on analytic solids; triangle soups have to be sewn into a shell first and sewing is the known failure mode",
            fidelity: "would turn a mesh into a B-rep, which plan I06 forbids as a silent conversion",
            speed: "not measured on these fixtures; worker startup and shell sewing dominate small meshes, exact booleans are moderate on large solids",
            provenance: "OpenCASCADE 7.8.1 historical baseline, not shipped",
        },
        BooleanCandidate {
            name: "igl-csg",
            license: "MPL-2.0",
            packaging: "C++ header-only; file-level copyleft, needs a licence review before shipping",
            interface: "triangle soups through libigl's mesh boolean wrappers",
            robustness: "depends on the wrapped backend (CGAL or Manifold); it is not a kernel of its own",
            fidelity: "passes the backend's output through",
            speed: "not measured on these fixtures; depends on the wrapped backend",
            provenance: "libigl",
        },
        BooleanCandidate {
            name: "clipper2",
            license: "BSL-1.0",
            packaging: "C++ and Rust crates, permissive",
            interface: "2D polygon clipping only; meshes would have to be sliced, offset and re-stitched by Cadpad",
            robustness: "exact for integer-scaled 2D polygons; the 3D stitching would be Cadpad's own code",
            fidelity: "no 3D kernel, so no fidelity claim until the stitching exists",
            speed: "not measured on these fixtures; 2D clipping is fast but no 3D stitching exists to compare",
            provenance: "AngusJohnson/Clipper2",
        },
    ];

    /// What Cadpad can do today on the three shapes the plan names, before any
    /// library is chosen. `today` describes the shipped code, not a wish list.
    pub const CAPABILITIES: &[BooleanCapability] = &[
        BooleanCapability {
            id: "holes",
            fixture: "fixtures/mesh/boolean_holes.stl (block with through and blind holes, closed, millimetre scale)",
            today: "no subtractive boolean between two mesh bodies; a hole can only be drawn by the builder that exports the STL, or approximated by move_mesh_edge and round_corner on an existing surface",
            required: "difference of a closed solid mesh by a closed tool mesh, closed output, volume within 1e-4 mm3 of the analytic value",
        },
        BooleanCapability {
            id: "adapters",
            fixture: "fixtures/mesh/boolean_adapter.stl (pipe stub meeting a block at an angle, two closed bodies)",
            today: "no union; continue_plane only clips one body against a plane and requires a single cross-section loop, so it cannot join two bodies",
            required: "union of two closed meshes, one closed manifold out, no self-intersection left inside",
        },
        BooleanCapability {
            id: "embossing",
            fixture: "fixtures/mesh/boolean_emboss.stl (raised text or logo solid on a face, closed)",
            today: "no union or difference; an emboss is only available from the builder that made the STL",
            required: "union or difference of a thin closed body against a face, closed output, the original face's deviation outside the embossed region unchanged",
        },
    ];

    /// The study (I05). Anything that selects a boolean library has to cite this
    /// record and the measurements behind it; `decision` stays undecided until
    /// the measurements exist.
    pub const BOOLEAN_LIBRARY_STUDY: BooleanLibraryStudy = BooleanLibraryStudy {
        question: "Which boolean implementation can combine closed mesh bodies for Cadpad's native path without changing a mesh into a B-rep, without Python at runtime, and within the packaging and licence rules",
        method: &[
            "Run the same fixture bytes through every candidate on the reference machine, at one tolerance (1e-4 mm) and with no pre-decimation",
            "Gate on licence and packaging first: a candidate that needs Python or Node at runtime, or whose licence forbids shipping in the desktop bundle, is recorded and dropped before any timing",
            "For each capability record closedness of the output (boundary edges, non-manifold edges), signed volume against the analytic value, the largest deviation of vertices that were not near the boolean seam, and wall-clock time",
            "Record the same measurements for Cadpad's current operations on the same fixture, so the comparison shows what the new library adds rather than only that it works",
            "Repeat each run twice: the first with the fixture as shipped, the second after a small rigid transform of one operand, to expose tolerance-dependent failures",
            "Keep the outcome in this constant and in the step format: a candidate must be able to report which step regions it touched, so I04 signatures keep working",
        ],
        candidates: CANDIDATES,
        capabilities: CAPABILITIES,
        decision: "undecided: no candidate has been measured on the three fixtures yet, so no boolean library is selected or linked in the native path",
    };

    /// What a body is, when a solid and a mesh meet.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum BodyKind {
        /// A B-rep solid: the shape a builder or a STEP file holds.
        Solid,
        /// A triangle mesh: an imported or edited STL.
        Mesh,
    }

    /// How the result of a mixed operation is represented. Never inferred from
    /// the operands: a caller states it, and a mesh operand never yields B-rep.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum OutputRepresentation {
        /// A B-rep solid. Only reachable when both operands are solids.
        Brep,
        /// A triangle mesh, tessellated from the solid operand at the stated
        /// tolerance when one takes part.
        Mesh,
    }

    /// One mixed operation Cadpad defines, and what it owes the user.
    #[derive(Clone, Copy, Debug)]
    pub struct MixedOperationRule {
        pub operation: &'static str,
        pub operands: &'static [BodyKind],
        pub output: OutputRepresentation,
        /// Tessellation tolerance in mm the solid operand is meshed at. `None`
        /// only when no solid operand takes part.
        pub tessellation_tolerance_mm: Option<f64>,
        pub notes: &'static str,
    }

    /// The mixed operations the plan allows (I06). Every one of them works on
    /// both bodies at once, so the solid is tessellated and the output is a
    /// mesh: the original B-rep tools stay in the document untouched.
    pub const MIXED_OPERATIONS: &[MixedOperationRule] = &[
        MixedOperationRule {
            operation: "cut_mesh_with_solid",
            operands: &[BodyKind::Mesh, BodyKind::Solid],
            output: OutputRepresentation::Mesh,
            tessellation_tolerance_mm: Some(0.01),
            notes: "the solid stays a solid tool; the mesh result is a new mesh revision, the mesh source bytes stay readable",
        },
        MixedOperationRule {
            operation: "union_mesh_with_solid",
            operands: &[BodyKind::Mesh, BodyKind::Solid],
            output: OutputRepresentation::Mesh,
            tessellation_tolerance_mm: Some(0.01),
            notes: "adds the solid to the mesh as a triangle set; the solid is not edited",
        },
        MixedOperationRule {
            operation: "intersect_mesh_with_solid",
            operands: &[BodyKind::Mesh, BodyKind::Solid],
            output: OutputRepresentation::Mesh,
            tessellation_tolerance_mm: Some(0.01),
            notes: "keeps the common volume as a mesh; the solid is not edited",
        },
    ];

    impl MixedOperationRule {
        /// The rule for a named mixed operation, if Cadpad defines one.
        pub fn of(operation: &str) -> Option<&'static Self> {
            MIXED_OPERATIONS
                .iter()
                .find(|rule| rule.operation == operation)
        }
    }

    /// Why a mixed operation request is refused.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum MixedOperationError {
        /// Cadpad defines no such mixed operation.
        UnknownOperation { operation: String },
        /// The request does not name one solid and one mesh.
        NotMixed { operation: String },
        /// A mesh cannot become a B-rep: the triangles have no faces to edit,
        /// and a STEP written from them would claim editable faces it lacks.
        MeshAsBrep {
            operation: String,
            mesh_instance: String,
        },
        /// The tessellation tolerance of the solid operand is absent or unusable.
        MissingTessellationTolerance { operation: String },
        /// The request does not say how the result is represented.
        MissingOutput { operation: String },
        /// The solid operand would be replaced by the mesh result; the original
        /// B-rep tool has to stay in the document.
        OriginalToolNotPreserved { operation: String },
    }

    impl std::fmt::Display for MixedOperationError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::UnknownOperation { operation } => {
                    write!(formatter, "{operation} is not a mixed solid and mesh operation Cadpad defines")
                }
                Self::NotMixed { operation } => write!(
                    formatter,
                    "{operation} needs one solid operand and one mesh operand"
                ),
                Self::MeshAsBrep { operation, mesh_instance } => write!(
                    formatter,
                    "{mesh_instance} is a mesh: {operation} cannot turn its triangles into editable faces, and a STEP written from them would claim faces it does not have"
                ),
                Self::MissingTessellationTolerance { operation } => write!(
                    formatter,
                    "{operation} tessellates the solid operand: pass a finite tessellation tolerance in millimetres"
                ),
                Self::MissingOutput { operation } => write!(
                    formatter,
                    "{operation} must say whether the result is a brep or a mesh"
                ),
                Self::OriginalToolNotPreserved { operation } => write!(
                    formatter,
                    "{operation} must keep the original solid tool: the result is a new mesh, not a replacement of the solid"
                ),
            }
        }
    }

    /// A request to combine a solid and a mesh body.
    #[derive(Clone, Debug, PartialEq)]
    pub struct MixedOperationRequest {
        pub operation: String,
        pub solid: Option<String>,
        pub mesh: Option<String>,
        pub output: Option<OutputRepresentation>,
        pub tessellation_tolerance_mm: Option<f64>,
        /// Whether the solid operand stays in the document as a tool of its own.
        pub keeps_original_tool: bool,
    }

    /// Smallest tessellation tolerance a mixed operation may ask for, in mm:
    /// finer than this, float32 STL coordinates cannot hold the chord error.
    pub const MIN_TESSELLATION_TOLERANCE_MM: f64 = 1e-4;
    /// Largest tessellation tolerance a mixed operation may ask for, in mm.
    pub const MAX_TESSELLATION_TOLERANCE_MM: f64 = 1.0;

    /// Check a mixed operation request against the rules of plan I06. Returns
    /// the rule that applies, or the typed reason the request is refused.
    pub fn validate_mixed_operation(
        request: &MixedOperationRequest,
    ) -> Result<&'static MixedOperationRule, MixedOperationError> {
        let operation = request.operation.clone();
        let Some(rule) = MixedOperationRule::of(&request.operation) else {
            return Err(MixedOperationError::UnknownOperation { operation });
        };
        if request.solid.is_none() || request.mesh.is_none() {
            return Err(MixedOperationError::NotMixed { operation });
        }
        match request.output {
            None => return Err(MixedOperationError::MissingOutput { operation }),
            Some(OutputRepresentation::Brep) => {
                return Err(MixedOperationError::MeshAsBrep {
                    operation,
                    mesh_instance: request.mesh.clone().unwrap_or_default(),
                });
            }
            Some(OutputRepresentation::Mesh) => {}
        }
        let tolerance = request.tessellation_tolerance_mm;
        if !tolerance.is_some_and(|value| {
            value.is_finite()
                && (MIN_TESSELLATION_TOLERANCE_MM..=MAX_TESSELLATION_TOLERANCE_MM).contains(&value)
        }) {
            return Err(MixedOperationError::MissingTessellationTolerance { operation });
        }
        if !request.keeps_original_tool {
            return Err(MixedOperationError::OriginalToolNotPreserved { operation });
        }
        Ok(rule)
    }

    /// The tolerance a mixed operation tessellates the solid operand at, when
    /// the request passes validation.
    pub fn tessellation_tolerance(
        request: &MixedOperationRequest,
    ) -> Result<f64, MixedOperationError> {
        validate_mixed_operation(request)?;
        request.tessellation_tolerance_mm.ok_or_else(|| {
            MixedOperationError::MissingTessellationTolerance {
                operation: request.operation.clone(),
            }
        })
    }
}

/// STL asset validation and import records (plan I02). An imported STL is an
/// immutable asset: the bytes are stored as they arrived and the unit, scale
/// and transform the import chose are recorded beside them.
pub mod asset {
    pub use crate::stl_model::{
        StlAssetRecord, StlImportOptions, StlUnits, StlValidationReport, import_stl_asset,
        validate_stl,
    };
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MirrorAxis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AxisAngle {
    /// Rotation axis in mesh coordinates; need not be unit length.
    pub axis: [f64; 3],
    /// Rotation angle in degrees.
    pub angle_deg: f64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransformMesh {
    pub workspace_id: String,
    /// Current committed revision the draft is based on.
    pub expected_base_revision: String,
    /// Continue an existing draft instead of starting a new one.
    pub draft_id: Option<String>,
    /// Managed asset key as listed by get_project (the `assets` map). Must be STL.
    pub asset: String,
    /// Translation in millimetres, applied after scale and rotation.
    pub translate: Option<[f64; 3]>,
    /// Rotation about an axis through the origin, applied after scale.
    pub rotate: Option<AxisAngle>,
    /// Per-axis scale factors. Negative components mirror and flip winding.
    pub scale: Option<[f64; 3]>,
    pub mirror_axis: Option<MirrorAxis>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StageMeshEdit {
    workspace_id: String,
    expected_base_revision: String,
    instance_id: String,
    #[schemars(length(min = 1, max = 16))]
    operations: Vec<crate::mesh_edit::MeshEditOperation>,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct StagedMeshEdit {
    draft_id: String,
    base_revision: String,
    before_facets: usize,
    after_facets: usize,
    bounds_min_mm: [f64; 3],
    bounds_max_mm: [f64; 3],
    /// What the edit actually changed, measured on the encoded STL.
    change: MeshChange,
}

/// The measured difference between the mesh before and after an edit.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub(crate) struct MeshChange {
    /// Facets in the result that were not in the input.
    pub changed_facets: usize,
    /// Area of those facets.
    pub changed_area_mm2: f64,
    /// Largest distance from a changed vert to the other surface, both ways:
    /// how far the visible surface moved.
    pub max_deviation_mm: f64,
    /// Box around every changed vert, for framing capture_views on the edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_bounds_min_mm: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_bounds_max_mm: Option<[f64; 3]>,
    /// Plain reading of the change for the reply to the user.
    pub reading: String,
}

/// Facets that become zero-area once their corners are rounded to f32.
fn f32_collapsed(mesh: &crate::mates::types::Mesh) -> usize {
    mesh.triangles
        .iter()
        .filter(|triangle| {
            let [a, b, c] = triangle.map(|id| mesh.vertices[id as usize].as_vec3());
            (b - a).cross(c - a).length_squared() == 0.0
        })
        .count()
}

/// Measure what changed between two meshes read from STL coordinates.
pub(crate) fn mesh_change(
    before: &crate::mates::types::Mesh,
    after: &crate::mates::types::Mesh,
) -> MeshChange {
    use parry3d_f64::{math::Vector, query::PointQuery, shape::TriMesh};
    use std::collections::HashSet;
    let key = |p: DVec3| p.as_vec3().to_array().map(f32::to_bits);
    let facet_key = |mesh: &crate::mates::types::Mesh, t: &[u32; 3]| {
        let mut corners = t.map(|id| key(mesh.vertices[id as usize]));
        corners.sort_unstable();
        corners
    };
    let before_facets: HashSet<_> = before
        .triangles
        .iter()
        .map(|t| facet_key(before, t))
        .collect();
    let after_facets: HashSet<_> = after
        .triangles
        .iter()
        .map(|t| facet_key(after, t))
        .collect();
    let mut changed_facets = 0;
    let mut changed_area_mm2 = 0.0;
    for (index, t) in after.triangles.iter().enumerate() {
        if !before_facets.contains(&facet_key(after, t)) {
            changed_facets += 1;
            changed_area_mm2 += after.area(index);
        }
    }
    let changed_verts = |from: &crate::mates::types::Mesh, other: &HashSet<[[u32; 3]; 3]>| {
        let mut verts: Vec<DVec3> = from
            .triangles
            .iter()
            .filter(|t| !other.contains(&facet_key(from, t)))
            .flat_map(|t| t.map(|id| from.vertices[id as usize]))
            .collect();
        verts.sort_by(|l, r| key(*l).cmp(&key(*r)));
        verts.dedup_by(|l, r| key(*l) == key(*r));
        verts
    };
    let added = changed_verts(after, &before_facets);
    let removed = changed_verts(before, &after_facets);
    // Corners alone miss a surface that sweeps between two far corners (a
    // facet joining two moved edges), so the middle of every changed facet's
    // sides is measured as well.
    let with_midpoints =
        |from: &crate::mates::types::Mesh, other: &HashSet<[[u32; 3]; 3]>, corners: &[DVec3]| {
            let mut samples = corners.to_vec();
            for t in from
                .triangles
                .iter()
                .filter(|t| !other.contains(&facet_key(from, t)))
            {
                let [a, b, c] = t.map(|id| from.vertices[id as usize]);
                samples.extend([(a + b) / 2.0, (b + c) / 2.0, (c + a) / 2.0]);
            }
            samples
        };
    let added_samples = with_midpoints(after, &before_facets, &added);
    let removed_samples = with_midpoints(before, &after_facets, &removed);
    let surface = |mesh: &crate::mates::types::Mesh| {
        TriMesh::new(
            mesh.vertices
                .iter()
                .map(|p| Vector::from_array(p.to_array()))
                .collect(),
            mesh.triangles.clone(),
        )
        .ok()
    };
    let mut max_deviation_mm = 0.0_f64;
    if let (Some(old), Some(new)) = (surface(before), surface(after)) {
        for p in &added_samples {
            max_deviation_mm = max_deviation_mm
                .max(old.distance_to_local_point(Vector::from_array(p.to_array()), false));
        }
        for p in &removed_samples {
            max_deviation_mm = max_deviation_mm
                .max(new.distance_to_local_point(Vector::from_array(p.to_array()), false));
        }
    }
    let bounds = added
        .iter()
        .chain(&removed)
        .fold(None, |bounds: Option<(DVec3, DVec3)>, p| {
            Some(match bounds {
                Some((lo, hi)) => (lo.min(*p), hi.max(*p)),
                None => (*p, *p),
            })
        });
    let reading = match bounds {
        None => "The edit changed nothing.".to_string(),
        Some((lo, hi)) => {
            let size = hi - lo;
            let mut reading = format!(
                "The surface moved by up to {max_deviation_mm:.3} mm over {changed_area_mm2:.2} mm² inside a {:.2} × {:.2} × {:.2} mm region.",
                size.x, size.y, size.z
            );
            if max_deviation_mm < 0.5 {
                reading.push_str(" That is small on screen: frame capture_views on the changed bounds before telling the user it is visible.");
            }
            reading
        }
    };
    MeshChange {
        changed_facets,
        changed_area_mm2,
        max_deviation_mm,
        changed_bounds_min_mm: bounds.map(|(lo, _)| lo.to_array()),
        changed_bounds_max_mm: bounds.map(|(_, hi)| hi.to_array()),
        reading,
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoundMeshCorner {
    workspace_id: String,
    expected_base_revision: String,
    /// The user's pick on the flat strip, ledge or chamfer to round, exactly as
    /// the selection gives it.
    face: crate::tools::Entity,
    /// Radius of the round. Omit unless the user gave one: Cadpad measures the
    /// neighboring round's radius.
    radius_mm: Option<f64>,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MakeMeshFlush {
    workspace_id: String,
    expected_base_revision: String,
    /// The user's pick on the face that is out of level: the riser of the
    /// step, the top of the raised or sunken pad, or a tilted face whose far
    /// end is short of or past the level. The end moves; the rest of the face
    /// stretches and tilts to follow.
    face: crate::tools::Entity,
    /// The user's pick on the face it should be level with. A face parallel
    /// (a pad top) or perpendicular (a riser) to the reference goes onto the
    /// reference's plane; for a tilted face, Cadpad takes the reference's own
    /// plane when the face's end can reach it, else the plane through the
    /// reference's extreme boundary along the move (a side wall's top end).
    /// Optional when `reference_edge` is given.
    reference: Option<crate::tools::Entity>,
    /// An `edge:N` reference: level the face's end with that edge, along the
    /// plane of a face that meets it. Takes the place of `reference` when the
    /// reference face has no end of the right height.
    reference_edge: Option<crate::tools::Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveMeshStep {
    workspace_id: String,
    expected_base_revision: String,
    /// The user's pick on the small face where two surfaces fail to line up
    /// (a step, sliver or seam between two surfaces that run through it, such
    /// as a rounded edge whose profile changes slightly partway along).
    face: crate::tools::Entity,
    /// A face or edge on the side that stays unchanged; the other side moves
    /// onto its profile. Optional: without it the side whose surface runs the
    /// shorter distance along the sweep conforms, and sides of comparable
    /// length are refused with both lengths so you can say which stays.
    keep: Option<crate::tools::Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtendMeshFace {
    workspace_id: String,
    expected_base_revision: String,
    /// The user's pick on the face to carry out: the flat whose end stops
    /// short of (or runs past) the corner it should reach, with a round,
    /// chamfer or ledge in between.
    face: crate::tools::Entity,
    /// Where it should stop, as a face: the face's far boundary edge is the
    /// corner, and the face beyond it (the wall) closes the corner. A face
    /// that is itself the wall (not parallel to `face`) is taken as the wall.
    to_face: Option<crate::tools::Entity>,
    /// Where it should stop, as an STL edge (`edge:N`): the corner's edge.
    to_edge: Option<crate::tools::Entity>,
    /// A face or an STL edge whose height `face` should take first (the same
    /// levelling make_mesh_flush does) before it is carried out. Optional.
    level_with: Option<crate::tools::Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveMeshEdge {
    workspace_id: String,
    expected_base_revision: String,
    /// The STL edge to move: an `edge:N` reference as get_selection or
    /// trace_mesh_edges returns it. The collinear run of crease or open edges
    /// that continues the picked segment moves with it.
    edge: crate::tools::Entity,
    /// Another STL edge: move the edge onto the line through it.
    to_edge: Option<crate::tools::Entity>,
    /// A face: move the edge onto that face's plane.
    to_face: Option<crate::tools::Entity>,
    /// A point in part millimetres: move the edge through it.
    to_point: Option<[f64; 3]>,
    /// A translation [x, y, z] in millimetres.
    offset_mm: Option<[f64; 3]>,
    /// Constrain the move to this direction (need not be unit length): the
    /// edge moves along it by the distance that reaches the target. Without it
    /// the move is the shortest one.
    direction: Option<[f64; 3]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepairMeshFolds {
    workspace_id: String,
    expected_base_revision: String,
}

/// A staged edit chosen from the user's picks.
#[derive(Serialize, JsonSchema)]
pub(crate) struct StagedSelectionEdit {
    #[serde(flatten)]
    staged: StagedMeshEdit,
    /// The edit Cadpad chose from the picks.
    operation: crate::mesh_edit::MeshEditOperation,
}

/// One face the user picked, measured on the revision they picked it on. The
/// pick travels into the step so its region keeps the `face:{index}` alias and
/// a signature that can find the same surface again after the source changes.
struct PickedFace {
    center: DVec3,
    normal: DVec3,
    /// Radius of the round beside the face, when one was fitted.
    fitted_round: Option<f64>,
    pick: features::MeshPick,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplaceMeshOriginal {
    pub workspace_id: String,
    /// Current committed revision that holds the active mesh edit.
    pub expected_base_revision: String,
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct ReplacedMeshOriginal {
    pub entry: String,
    pub job_id: String,
    pub previous_source_sha256: String,
    pub source_sha256: String,
}

fn edit_failure(index: Option<usize>, error: crate::mesh_edit::MeshEditError) -> Error {
    use crate::mesh_edit::MeshEditError;
    let code = match &error {
        MeshEditError::UnsupportedEdit(_)
        | MeshEditError::Rejected(_)
        // An edit that needs a closed solid says how open the surface is in its
        // message, so the caller can tell the user what is missing.
        | MeshEditError::RequiresClosed { .. }
        | MeshEditError::UnsupportedDirection => "UNSUPPORTED_EDIT",
        MeshEditError::NonFinitePlane
        | MeshEditError::ZeroNormal
        | MeshEditError::InvalidBoundary
        | MeshEditError::BoundaryOffPlane
        | MeshEditError::InvalidPolygon
        | MeshEditError::Ambiguous(_)
        | MeshEditError::InvalidRadius => "INVALID_REQUEST",
        _ => "MESH_EDIT_FAILED",
    };
    let detail = error.to_string();
    let message = match index {
        Some(index) => format!("Mesh edit {}: {detail}", index + 1),
        None => detail,
    };
    Error::domain(code, message)
}

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?
}

fn finite3(value: [f64; 3], label: &str) -> Result<[f64; 3]> {
    if value.iter().any(|v| !v.is_finite()) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("{label} components must be finite"),
        ));
    }
    Ok(value)
}

/// Compose the requested ops into one matrix plus a winding-flip flag.
/// Order: scale (with mirror folded in) → rotate → translate.
/// The parameters of a transform as one mesh edit operation record.
fn transform_operations(args: &TransformMesh) -> serde_json::Value {
    let mut operation = serde_json::json!({"kind": "transform_mesh"});
    if let Some(translate) = args.translate {
        operation["translate"] = serde_json::json!(translate);
    }
    if let Some(rotate) = args.rotate {
        operation["rotate"] =
            serde_json::json!({"axis": rotate.axis, "angle_deg": rotate.angle_deg});
    }
    if let Some(scale) = args.scale {
        operation["scale"] = serde_json::json!(scale);
    }
    if let Some(axis) = args.mirror_axis {
        operation["mirror_axis"] = serde_json::json!(match axis {
            MirrorAxis::X => "x",
            MirrorAxis::Y => "y",
            MirrorAxis::Z => "z",
        });
    }
    serde_json::json!([operation])
}

pub(crate) fn compose(args: &TransformMesh) -> Result<(DMat4, bool)> {
    let mut scale = args.scale.unwrap_or([1.0, 1.0, 1.0]);
    finite3(scale, "scale")?;
    if scale.iter().any(|v| *v == 0.0) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "scale components must be non-zero",
        ));
    }
    if let Some(axis) = args.mirror_axis {
        match axis {
            MirrorAxis::X => scale[0] = -scale[0],
            MirrorAxis::Y => scale[1] = -scale[1],
            MirrorAxis::Z => scale[2] = -scale[2],
        }
    }
    // An odd number of negative axes inverts triangle winding.
    let flip = scale.iter().filter(|v| **v < 0.0).count() % 2 == 1;
    let scale_abs = DVec3::new(scale[0].abs(), scale[1].abs(), scale[2].abs());

    let rotation = match args.rotate {
        Some(rotate) => {
            let axis = DVec3::from_array(finite3(rotate.axis, "rotate.axis")?);
            if axis.length_squared() == 0.0 || !rotate.angle_deg.is_finite() {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "rotate requires a non-zero axis and finite angle_deg",
                ));
            }
            DQuat::from_axis_angle(axis.normalize(), rotate.angle_deg.to_radians())
        }
        None => DQuat::IDENTITY,
    };
    let translate = DVec3::from_array(finite3(
        args.translate.unwrap_or([0.0, 0.0, 0.0]),
        "translate",
    )?);

    if args.translate.is_none()
        && args.rotate.is_none()
        && args.scale.is_none()
        && args.mirror_axis.is_none()
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "transform_mesh requires at least one of translate, rotate, scale or mirror_axis",
        ));
    }
    let matrix = DMat4::from_scale_rotation_translation(scale_abs, rotation, translate);
    Ok((matrix, flip))
}

/// Read an STL blob as a triangle soup. Vertices stream in facet order.
pub(crate) fn read_triangles(bytes: &[u8]) -> Result<Vec<[[f64; 3]; 3]>> {
    let mut triangles = Vec::new();
    let mut facet = [[0.0f64; 3]; 3];
    let mut corner = 0usize;
    portable::visit_stl(bytes, |point| {
        facet[corner] = point;
        corner += 1;
        if corner == 3 {
            corner = 0;
            triangles.push(facet);
        }
        Ok(())
    })?;
    if triangles.is_empty() {
        return Err(Error::domain("INVALID_GEOMETRY", "STL has no triangles"));
    }
    Ok(triangles)
}

/// Binary STL writer: 80-byte header, u32 count, 50-byte facets, in canonical
/// triangle order (see `mesh_canonical`).
pub(crate) fn write_stl_binary(triangles: &[[[f64; 3]; 3]]) -> Result<Vec<u8>> {
    let count = u32::try_from(triangles.len())
        .map_err(|_| Error::domain("RESOURCE_LIMIT", "Mesh exceeds STL facet count limit"))?;
    let mut out = Vec::with_capacity(84 + triangles.len() * 50);
    let mut header = [b' '; 80];
    header[..11].copy_from_slice(b"Cadpad mesh");
    out.extend_from_slice(&header);
    out.extend_from_slice(&count.to_le_bytes());
    for triangle in triangles {
        let [a, b, c] = *triangle;
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let normal = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let normal = if length > 0.0 {
            [normal[0] / length, normal[1] / length, normal[2] / length]
        } else {
            [0.0, 0.0, 0.0]
        };
        for value in normal {
            out.extend_from_slice(&(value as f32).to_le_bytes());
        }
        for vertex in triangle {
            for coordinate in vertex {
                let value = *coordinate as f32;
                if !value.is_finite() {
                    return Err(Error::domain(
                        "INVALID_GEOMETRY",
                        "Transform produced non-finite coordinates",
                    ));
                }
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    // Every mesh edit output is stored in canonical triangle order, so two edits
    // of the same geometry hash alike and consecutive edits diff small.
    crate::mesh_canonical::canonicalize(&out)
}

/// What a fold repair would change, measured on the source bytes without
/// writing anything (plan I03).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FoldRepairPreview {
    /// Digest of the unrepaired source the preview was measured on.
    pub source_digest: String,
    pub triangles_before: usize,
    pub triangles_after: usize,
    /// Folded pairs found: coplanar triangles facing opposite ways.
    pub folded_pairs: usize,
    /// Folded faces the repair removes.
    pub removed: usize,
}

/// Preview the fold repair on an STL without touching its bytes (plan I03).
/// The repair itself is a staged edit: it becomes a recorded step over the
/// unrepaired source, so it can be previewed before it is kept and undone after
/// it is, and the unrepaired source stays readable either way.
pub fn preview_fold_repair(bytes: &[u8]) -> Result<FoldRepairPreview> {
    let triangles = read_triangles(bytes)?;
    let soup: Vec<[[f32; 3]; 3]> = triangles
        .into_iter()
        .map(|triangle| triangle.map(|point| point.map(|coordinate| coordinate as f32)))
        .collect();
    let mesh = crate::mates::types::Mesh::from_soup(&soup);
    if let crate::mesh_edit::SurfaceKind::Open { boundary_edges } =
        crate::mesh_edit::surface_kind(&mesh)
    {
        return Err(Error::domain(
            "UNSUPPORTED_EDIT",
            crate::mesh_edit::MeshEditError::RequiresClosed { boundary_edges }.to_string(),
        ));
    }
    let folded = crate::mesh_surface::find_folds(&mesh);
    let (repaired, removed) = if folded.is_empty() {
        (mesh.clone(), 0)
    } else {
        crate::mesh_surface::repair_folds(&mesh)
            .map_err(|error| Error::domain("UNSUPPORTED_EDIT", error.to_string()))?
    };
    Ok(FoldRepairPreview {
        source_digest: portable::bytes_hash(bytes),
        triangles_before: mesh.triangles.len(),
        triangles_after: repaired.triangles.len(),
        folded_pairs: folded.len(),
        removed,
    })
}

/// Resolve a caller-supplied asset reference to a managed `inputs.assets` key.
/// Accepts the bare key, an `assets/`-prefixed path, or the stripped form.
fn resolve_asset_key<'a>(assets: &'a BTreeMap<String, String>, requested: &str) -> Result<&'a str> {
    if requested.is_empty() || requested.len() > 512 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "asset must be 1–512 characters",
        ));
    }
    let stripped = requested.strip_prefix("assets/").unwrap_or(requested);
    let prefixed = format!("assets/{stripped}");
    let mut matches: Vec<&'a str> = Vec::new();
    for candidate in [requested, stripped, prefixed.as_str()] {
        if let Some((key, _)) = assets.get_key_value(candidate) {
            if !matches.contains(&key.as_str()) {
                matches.push(key.as_str());
            }
        }
    }
    match matches.as_slice() {
        [key] => Ok(key),
        [] => Err(Error::domain(
            "INVALID_REQUEST",
            format!(
                "Unknown asset {requested:?}; STL assets: {}",
                available_stl(assets)
            ),
        )),
        _ => Err(Error::domain(
            "INVALID_REQUEST",
            format!("Asset reference {requested:?} is ambiguous"),
        )),
    }
}

fn available_stl(assets: &BTreeMap<String, String>) -> String {
    let names: Vec<&str> = assets
        .keys()
        .filter(|key| key.to_ascii_lowercase().ends_with(".stl"))
        .map(String::as_str)
        .collect();
    if names.is_empty() {
        "(none)".into()
    } else {
        names.join(", ")
    }
}

impl Core {
    /// Validate and stage mesh bytes without changing the displayed revision.
    pub(crate) async fn stage_mesh_edit(
        &self,
        actor: &str,
        args: StageMeshEdit,
    ) -> Result<StagedMeshEdit> {
        self.stage_mesh_edit_picked(actor, args, &[]).await
    }

    /// Stage an edit together with the picks it was built from, so the step
    /// records each region under the entity alias the user selected and the
    /// signature of that surface. `picks` is aligned with `args.operations`.
    async fn stage_mesh_edit_picked(
        &self,
        actor: &str,
        args: StageMeshEdit,
        picks: &[Option<features::MeshPick>],
    ) -> Result<StagedMeshEdit> {
        use crate::{mates::types::Mesh, mesh_edit};

        if !(1..=16).contains(&args.operations.len()) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Pass one to sixteen mesh edit operations",
            ));
        }
        for operation in &args.operations {
            mesh_edit::validate_operation(operation).map_err(|error| edit_failure(None, error))?;
        }
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        let (asset, digest, source_digest) = {
            let workspaces = self.workspace(&args.workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let current = workspaces[&args.workspace_id].stored.current_revision();
            if current.id != args.expected_base_revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let (entry, digest) = crate::project_entry::stl_model_asset(&current.inputs)
                .filter(|_| crate::stl_model::is_mesh(&current.model))
                .ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "Open a standalone STL to edit its mesh",
                    )
                })?;
            if !current.model["parts"].as_array().is_some_and(|parts| {
                parts.len() == 1
                    && parts[0]["instance_id"].as_str() == Some(args.instance_id.as_str())
            }) {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "The selected STL instance is no longer current",
                ));
            }
            let asset = portable::mesh_edit_key(&entry).ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "This edit requires a managed project STL",
                )
            })?;
            let source_digest = current
                .inputs
                .mesh_edits
                .get(&asset)
                .map_or_else(|| digest.clone(), |edit| edit.source_digest.clone());
            (asset, digest, source_digest)
        };
        let blobs = self.root.join("blobs");
        let input_digest = digest.clone();
        let (bytes, before_facets, after_facets, min, max, change, operations, prefixed) =
            blocking(move || {
            if !portable::valid_hash(&digest) {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Invalid STL asset digest",
                ));
            }
            // This edit builds an indexed mesh and adjacency maps from the file.
            const MAX_EDIT_INPUT_BYTES: usize = 32 * 1024 * 1024;
            let bytes = portable::read_bounded(&blobs.join(&digest), MAX_EDIT_INPUT_BYTES)?;
            if portable::bytes_hash(&bytes) != digest {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Managed STL asset digest mismatch",
                ));
            }
            let triangles = read_triangles(&bytes)?;
            let before_facets = triangles.len();
            let soup: Vec<_> = triangles
                .into_iter()
                .map(|triangle| triangle.map(|point| point.map(|coordinate| coordinate as f32)))
                .collect();
            let mut mesh = Mesh::from_soup(&soup);
            drop(soup);
            if mesh.triangles.len() != before_facets {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "The input STL contains collapsed facets",
                ));
            }
            let input = mesh.clone();
            let collapsed_before = f32_collapsed(&input);
            // An input that already folds a face over itself is repaired first,
            // so the edit and its fold check start from a clean mesh. The
            // repair is recorded ahead of the edit.
            let mut recorded = args.operations.clone();
            if !matches!(
                args.operations.first(),
                Some(mesh_edit::MeshEditOperation::RepairFolds {})
            ) && !crate::mesh_surface::find_folds(&mesh).is_empty()
            {
                mesh = crate::mesh_surface::repair_folds(&mesh)
                    .map_err(|error| edit_failure(None, error))?
                    .0;
                recorded.insert(0, mesh_edit::MeshEditOperation::RepairFolds {});
            }
            // A repair recorded ahead of the edit has no pick of its own, so the
            // caller's picks move along with the operations they belong to.
            let prefixed = recorded.len() > args.operations.len();
            let operations = serde_json::to_value(&recorded)?;
            let mut readings: Vec<String> = Vec::new();
            for (index, operation) in args.operations.iter().enumerate() {
                let (edited, reading) = mesh_edit::apply_edit_described(&mesh, operation)
                    .map_err(|error| edit_failure(Some(index), error))?;
                mesh = edited;
                readings.extend(reading);
                let collapsed = f32_collapsed(&mesh);
                if collapsed > collapsed_before {
                    let kind = serde_json::to_value(operation)
                        .ok()
                        .and_then(|value| value["kind"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    return Err(Error::domain(
                        "MESH_EDIT_FAILED",
                        format!(
                            "Mesh edit {} ({kind}) left {} zero-area facets. This is a defect in the {kind} edit, not a precision limit of the model: tell the user the edit failed and do not try other operations to work around it.",
                            index + 1,
                            collapsed - collapsed_before
                        ),
                    ));
                }
            }
            let triangles: Vec<_> = mesh
                .triangles
                .iter()
                .map(|triangle| {
                    triangle.map(|index| {
                        mesh.vertices[index as usize]
                            .as_vec3()
                            .as_dvec3()
                            .to_array()
                    })
                })
                .collect();
            let bytes = write_stl_binary(&triangles)?;
            let encoded = Mesh::from_binary_stl(&bytes).ok_or_else(|| {
                Error::domain("INVALID_GEOMETRY", "Could not read the edited STL")
            })?;
            if encoded.triangles.len() != triangles.len()
                || encoded.vertices.len() != mesh.vertices.len()
                || f32_collapsed(&encoded) > collapsed_before
            {
                return Err(Error::domain(
                    "MESH_EDIT_FAILED",
                    "The edited mesh merges verts or facets once written as STL. This is a defect in the edit, not a precision limit of the model: tell the user the edit failed and do not try other operations to work around it.",
                ));
            }
            let mut change = mesh_change(&input, &encoded);
            if !readings.is_empty() {
                change.reading = format!("{} {}", readings.join(" "), change.reading);
            }
            let (min, max) = encoded.vertices.iter().copied().fold(
                (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
                |(min, max), vertex| (min.min(vertex), max.max(vertex)),
            );
            Ok((
                bytes,
                before_facets,
                triangles.len(),
                min.to_array(),
                max.to_array(),
                change,
                operations,
                prefixed,
            ))
        })
        .await?;
        let digest = self.store_asset_blob(bytes).await?;
        let mut workspaces = self.workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let stored = &mut workspaces.get_mut(&args.workspace_id).unwrap().stored;
        if stored.current != args.expected_base_revision {
            return Err(Error::domain(
                "REVISION_CONFLICT",
                "Expected base is no longer current",
            ));
        }
        let mut draft = Self::input_draft(
            stored.current_revision().inputs.clone(),
            &stored.current,
            actor,
        );
        let mut record = draft
            .inputs
            .mesh_edits
            .remove(&asset)
            .unwrap_or_else(|| portable::MeshEditRecord::untouched(&source_digest));
        let mut step_picks = picks.to_vec();
        if prefixed {
            step_picks.insert(0, None);
        }
        record.push_step_picked(
            "mesh_edit",
            operations,
            &input_digest,
            &digest,
            &step_picks,
        );
        draft.inputs.assets.insert(asset.clone(), digest);
        draft.inputs.mesh_edits.insert(asset, record);
        self.validate_asset_budget(&draft.inputs).await?;
        portable::validate_inputs(&draft.inputs)?;
        let mut next = stored.clone();
        next.drafts.insert(draft.id.clone(), draft.clone());
        self.persist(&next).await?;
        *stored = next;
        Ok(StagedMeshEdit {
            draft_id: draft.id,
            base_revision: draft.base_revision,
            before_facets,
            after_facets,
            bounds_min_mm: min,
            bounds_max_mm: max,
            change,
        })
    }

    /// Read one picked STL face: center, unit normal, and neighboring round.
    async fn picked_mesh_face(
        &self,
        actor: &str,
        workspace_id: &str,
        face: &crate::tools::Entity,
    ) -> Result<PickedFace> {
        let reply = self
            .query_as_actor(
                actor,
                workspace_id,
                &face.revision,
                "inspect",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "revision": face.revision,
                    "entities": [face],
                }),
            )
            .await?;
        let entity = &reply["entities"][0];
        if entity["kind"] != "face" {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Pick a face of the STL, not an edge or the whole part. An edge pick that should move onto another edge, a face or a point goes to move_mesh_edge",
            ));
        }
        let vector = |value: &serde_json::Value| -> Option<DVec3> {
            let items = value.as_array()?;
            (items.len() == 3).then(|| {
                DVec3::new(
                    items[0].as_f64().unwrap_or(f64::NAN),
                    items[1].as_f64().unwrap_or(f64::NAN),
                    items[2].as_f64().unwrap_or(f64::NAN),
                )
            })
        };
        let (Some(center), Some(normal)) = (vector(&entity["center"]), vector(&entity["normal"]))
        else {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "The picked face has no center or normal",
            ));
        };
        if !center.is_finite() || !normal.is_finite() || normal.length_squared() < 1e-12 {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "The picked face has no center or normal",
            ));
        }
        Ok(PickedFace {
            center,
            normal: normal.normalize(),
            fitted_round: entity["fitted_round"]["radius_mm"].as_f64(),
            pick: features::MeshPick {
                alias: face.entity_id.clone(),
                signature: features::MeshRegionSignature::of_face(entity),
            },
        })
    }

    /// Round a picked flat strip into the corner it sits in.
    pub(crate) async fn round_mesh_corner(
        &self,
        actor: &str,
        args: RoundMeshCorner,
    ) -> Result<StagedSelectionEdit> {
        let PickedFace {
            center,
            normal,
            fitted_round: fitted,
            pick,
        } = self
            .picked_mesh_face(actor, &args.workspace_id, &args.face)
            .await?;
        // Cadpad measures the radius from the neighboring round when none is
        // given; the kernel reports when there is nothing to measure.
        let radius_mm = args.radius_mm.or(fitted);
        if radius_mm.is_some_and(|radius| !radius.is_finite() || radius <= 0.0) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "radius_mm must be a positive number of millimetres",
            ));
        }
        let operation = crate::mesh_edit::MeshEditOperation::RoundCorner {
            region_point: center.to_array(),
            region_normal: normal.to_array(),
            radius_mm,
        };
        let staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id: args.face.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick)],
            )
            .await?;
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// Remove faces folded over themselves from the open standalone STL.
    pub(crate) async fn repair_mesh_folds(
        &self,
        actor: &str,
        args: RepairMeshFolds,
    ) -> Result<StagedSelectionEdit> {
        let instance_id = {
            let workspaces = self.workspace(&args.workspace_id).await?;
            let current = workspaces[&args.workspace_id].stored.current_revision();
            current.model["parts"]
                .as_array()
                .filter(|parts| parts.len() == 1)
                .and_then(|parts| parts[0]["instance_id"].as_str().map(str::to_owned))
                .ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "Open a standalone STL to edit its mesh",
                    )
                })?
        };
        let operation = crate::mesh_edit::MeshEditOperation::RepairFolds {};
        let staged = self
            .stage_mesh_edit(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id,
                    operations: vec![operation.clone()],
                },
            )
            .await?;
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// A point on the picked face or edge that says which side of a step stays.
    async fn picked_keep_point(
        &self,
        actor: &str,
        workspace_id: &str,
        keep: &crate::tools::Entity,
    ) -> Result<DVec3> {
        let reply = self
            .query_as_actor(
                actor,
                workspace_id,
                &keep.revision,
                "inspect",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "revision": keep.revision,
                    "entities": [keep],
                }),
            )
            .await?;
        let entity = &reply["entities"][0];
        let center = entity["center"].as_array().filter(|items| items.len() == 3);
        match (entity["kind"].as_str(), center) {
            (Some("face" | "edge"), Some(items)) => {
                let point = DVec3::new(
                    items[0].as_f64().unwrap_or(f64::NAN),
                    items[1].as_f64().unwrap_or(f64::NAN),
                    items[2].as_f64().unwrap_or(f64::NAN),
                );
                if point.is_finite() {
                    return Ok(point);
                }
                Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "The picked keep reference has no center",
                ))
            }
            _ => Err(Error::domain(
                "INVALID_REQUEST",
                "keep must be a face or an edge of the STL on the side of the step that stays",
            )),
        }
    }

    /// Close a step: move the shorter side of two surfaces that fail to line up
    /// onto the other side's profile, so the small face between them vanishes.
    pub(crate) async fn remove_mesh_step(
        &self,
        actor: &str,
        args: RemoveMeshStep,
    ) -> Result<StagedSelectionEdit> {
        if let Some(keep) = &args.keep {
            if keep.instance_id != args.face.instance_id {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Every pick must be on the same STL",
                ));
            }
            if keep.revision != args.expected_base_revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "A pick belongs to another revision than expected_base_revision",
                ));
            }
        }
        let PickedFace {
            center,
            normal,
            pick,
            ..
        } = self
            .picked_mesh_face(actor, &args.workspace_id, &args.face)
            .await?;
        let keep_point = match &args.keep {
            Some(keep) => Some(
                self.picked_keep_point(actor, &args.workspace_id, keep)
                    .await?
                    .to_array(),
            ),
            None => None,
        };
        let operation = crate::mesh_edit::MeshEditOperation::RemoveStep {
            face_point: center.to_array(),
            face_normal: normal.to_array(),
            keep_point,
        };
        let staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id: args.face.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick)],
            )
            .await?;
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// A picked face or STL edge as the target of a level or a stop.
    async fn picked_mesh_target(
        &self,
        actor: &str,
        workspace_id: &str,
        pick: &crate::tools::Entity,
    ) -> Result<crate::mesh_edit::LevelTarget> {
        if pick.entity_id.starts_with("edge:") {
            let [start, end] = self.picked_mesh_edge(actor, workspace_id, pick).await?;
            Ok(crate::mesh_edit::LevelTarget::Edge {
                start: start.to_array(),
                end: end.to_array(),
            })
        } else {
            let face = self.picked_mesh_face(actor, workspace_id, pick).await?;
            Ok(crate::mesh_edit::LevelTarget::Face {
                point: face.center.to_array(),
                normal: face.normal.to_array(),
            })
        }
    }

    /// Carry a picked face out to an edge or another face, replacing any
    /// round, chamfer or ledge in between with a sharp corner.
    pub(crate) async fn extend_mesh_face(
        &self,
        actor: &str,
        args: ExtendMeshFace,
    ) -> Result<StagedSelectionEdit> {
        if usize::from(args.to_face.is_some()) + usize::from(args.to_edge.is_some()) != 1 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Pass exactly one of to_face or to_edge",
            ));
        }
        if let Some(edge) = &args.to_edge
            && !edge.entity_id.starts_with("edge:")
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "to_edge must be an edge of the STL; pass a face as to_face instead",
            ));
        }
        if let Some(face) = &args.to_face
            && face.entity_id.starts_with("edge:")
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "to_face must be a face of the STL; pass an edge as to_edge instead",
            ));
        }
        for pick in std::iter::once(&args.face)
            .chain(args.to_face.iter())
            .chain(args.to_edge.iter())
            .chain(args.level_with.iter())
        {
            if pick.instance_id != args.face.instance_id {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Every pick must be on the same STL",
                ));
            }
            if pick.revision != args.expected_base_revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "A pick belongs to another revision than expected_base_revision",
                ));
            }
        }
        let PickedFace {
            center,
            normal,
            pick,
            ..
        } = self
            .picked_mesh_face(actor, &args.workspace_id, &args.face)
            .await?;
        let stop = self
            .picked_mesh_target(
                actor,
                &args.workspace_id,
                args.to_face
                    .as_ref()
                    .or(args.to_edge.as_ref())
                    .expect("checked above"),
            )
            .await?;
        let level_with = match &args.level_with {
            Some(pick) => Some(
                self.picked_mesh_target(actor, &args.workspace_id, pick)
                    .await?,
            ),
            None => None,
        };
        let operation = crate::mesh_edit::MeshEditOperation::ExtendFace {
            face_point: center.to_array(),
            face_normal: normal.to_array(),
            stop,
            level_with,
        };
        let staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id: args.face.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick)],
            )
            .await?;
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// Bring a picked step or pad level with a picked reference face.
    pub(crate) async fn make_mesh_flush(
        &self,
        actor: &str,
        args: MakeMeshFlush,
    ) -> Result<StagedSelectionEdit> {
        if args.reference.is_none() && args.reference_edge.is_none() {
            // A face that is itself a step between two surfaces needs no
            // reference: closing it is what "flush" means there.
            let PickedFace {
                center,
                normal,
                pick,
                ..
            } = self
                .picked_mesh_face(actor, &args.workspace_id, &args.face)
                .await?;
            let operation = crate::mesh_edit::MeshEditOperation::RemoveStep {
                face_point: center.to_array(),
                face_normal: normal.to_array(),
                keep_point: None,
            };
            let staged = self
                .stage_mesh_edit_picked(
                    actor,
                    StageMeshEdit {
                        workspace_id: args.workspace_id.clone(),
                        expected_base_revision: args.expected_base_revision.clone(),
                        instance_id: args.face.instance_id.clone(),
                        operations: vec![operation.clone()],
                    },
                    &[Some(pick)],
                )
                .await;
            match staged {
                Ok(staged) => return Ok(StagedSelectionEdit { staged, operation }),
                Err(Error::Domain { message, .. })
                    if message.contains(crate::mesh_step::NOT_A_STEP) => {}
                Err(error) => return Err(error),
            }
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Say what the face should be level with: pass reference (a face) or reference_edge (an STL edge)",
            ));
        }
        for pick in args.reference.iter().chain(args.reference_edge.iter()) {
            if pick.instance_id != args.face.instance_id {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Every pick must be on the same STL",
                ));
            }
        }
        if let Some(edge) = &args.reference_edge
            && !edge.entity_id.starts_with("edge:")
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "reference_edge must be an edge of the STL; pass a face as reference instead",
            ));
        }
        let PickedFace {
            center: face_center,
            normal: face_normal,
            pick,
            ..
        } = self
            .picked_mesh_face(actor, &args.workspace_id, &args.face)
            .await?;
        if let Some(edge) = &args.reference_edge {
            let [start, end] = self
                .picked_mesh_edge(actor, &args.workspace_id, edge)
                .await?;
            let operation = crate::mesh_edit::MeshEditOperation::LevelEnd {
                face_point: face_center.to_array(),
                face_normal: face_normal.to_array(),
                target: crate::mesh_edit::LevelTarget::Edge {
                    start: start.to_array(),
                    end: end.to_array(),
                },
            };
            return self.stage_level_end(actor, args, operation, pick).await;
        }
        let reference = args.reference.as_ref().expect("checked above");
        let reference_face = self
            .picked_mesh_face(actor, &args.workspace_id, reference)
            .await?;
        let (plane_point, plane_normal) = (reference_face.center, reference_face.normal);
        let alignment = face_normal.dot(plane_normal).abs();
        if alignment > 0.25 && alignment < 0.9 {
            // Neither a pad top nor a riser: the face's far end is what moves.
            let operation = crate::mesh_edit::MeshEditOperation::LevelEnd {
                face_point: face_center.to_array(),
                face_normal: face_normal.to_array(),
                target: crate::mesh_edit::LevelTarget::Face {
                    point: plane_point.to_array(),
                    normal: plane_normal.to_array(),
                },
            };
            return self.stage_level_end(actor, args, operation, pick).await;
        }
        // The riser's center is half the step above the plane; a pad top is the
        // whole step. Either way its side of the plane is the side to project.
        let height = (face_center - plane_point).dot(plane_normal);
        if height.abs() < 1e-4 {
            return Err(Error::domain(
                "UNSUPPORTED_EDIT",
                format!(
                    "The picked face is already flush with the reference: its center is {:.5} mm from the reference plane (the face is {:.1} degrees from parallel to it)",
                    height.abs(),
                    alignment.min(1.0).acos().to_degrees()
                ),
            ));
        }
        // A pad top that faces the reference plane is short of it. The step
        // projection raises what it can follow; when it cannot, the face's end
        // is raised to the plane directly.
        let short_pad = alignment >= 0.9 && face_normal.dot(plane_point - face_center) > 0.0;
        let raise_instead = crate::mesh_edit::MeshEditOperation::LevelEnd {
            face_point: face_center.to_array(),
            face_normal: face_normal.to_array(),
            target: crate::mesh_edit::LevelTarget::Face {
                point: plane_point.to_array(),
                normal: plane_normal.to_array(),
            },
        };
        let fallback = args.clone();
        let toward_face = if height > 0.0 {
            plane_normal
        } else {
            -plane_normal
        };
        // A picked normal carries rounding noise (1e-11 off its axis); a
        // plane that is really axis-aligned must be handed over exactly so.
        let toward_face = [DVec3::X, DVec3::Y, DVec3::Z]
            .into_iter()
            .flat_map(|axis| [axis, -axis])
            .find(|axis| (toward_face - *axis).length() < 1e-6)
            .unwrap_or(toward_face);
        let operation = crate::mesh_edit::MeshEditOperation::DropToPlane {
            plane_point: plane_point.to_array(),
            plane_normal: toward_face.to_array(),
            region_point: face_center.to_array(),
        };
        // A pad top whose outward side faces away from the plane sticks out
        // (material goes); one that faces the plane is short of it (material
        // is added). A riser has no such side: it is only moved.
        let outward = face_normal.dot(toward_face);
        let verb = if alignment < 0.25 {
            "Moved the step"
        } else if outward > 0.0 {
            "Lowered the picked face"
        } else {
            "Raised the picked face"
        };
        let staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id: args.face.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick.clone())],
            )
            .await;
        let mut staged = match staged {
            // Only when no faces connect the pick to the plane (no step to
            // project); one it found and refused (it would fold or tilt a
            // face) is the answer.
            Err(error)
                if short_pad
                    && error.code() == "UNSUPPORTED_EDIT"
                    && format!("{error:?}").contains("no faces connect it to the plane") =>
            {
                return self.stage_level_end(actor, fallback, raise_instead, pick).await;
            }
            staged => staged?,
        };
        staged.change.reading = format!(
            "{verb} by {:.3} mm onto the reference plane. {}",
            staged.change.max_deviation_mm, staged.change.reading
        );
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// Stage a [`MeshEditOperation::LevelEnd`](crate::mesh_edit::MeshEditOperation)
    /// built from a face pick and its reference. A refusal also lists the
    /// faces the caller could pick instead.
    async fn stage_level_end(
        &self,
        actor: &str,
        args: MakeMeshFlush,
        operation: crate::mesh_edit::MeshEditOperation,
        pick: features::MeshPick,
    ) -> Result<StagedSelectionEdit> {
        let MakeMeshFlush {
            workspace_id,
            expected_base_revision,
            face,
            reference,
            reference_edge,
        } = args;
        let staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: workspace_id.clone(),
                    expected_base_revision,
                    instance_id: face.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick)],
            )
            .await;
        match staged {
            Ok(staged) => Ok(StagedSelectionEdit { staged, operation }),
            Err(Error::Domain {
                code,
                message,
                details,
            }) if matches!(code.as_str(), "INVALID_REQUEST" | "UNSUPPORTED_EDIT") => {
                let extra = self
                    .flush_alternatives(
                        actor,
                        &workspace_id,
                        reference_edge.as_ref().or(reference.as_ref()),
                    )
                    .await;
                Err(Error::Domain {
                    code,
                    message: format!("{message}{extra}"),
                    details,
                })
            }
            Err(error) => Err(error),
        }
    }

    /// The faces next to a reference (or meeting its edge), with ids and
    /// extents, for a refusal to name.
    async fn flush_alternatives(
        &self,
        actor: &str,
        workspace_id: &str,
        reference: Option<&crate::tools::Entity>,
    ) -> String {
        let Some(reference) = reference else {
            return String::new();
        };
        let is_edge = reference.entity_id.starts_with("edge:");
        let method = if is_edge {
            "trace_mesh_edges"
        } else {
            "mesh_face_neighbors"
        };
        let Ok(reply) = self
            .query_as_actor(
                actor,
                workspace_id,
                &reference.revision,
                method,
                serde_json::json!({"entities": [reference]}),
            )
            .await
        else {
            return String::new();
        };
        if is_edge {
            let mut ids: Vec<&str> = reply["edges"][0]["incident_triangles"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|triangle| triangle["face_id"].as_str())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            return if ids.is_empty() {
                String::new()
            } else {
                format!(
                    " The reference edge borders {}; pass one of them as reference if its plane is the level meant.",
                    ids.join(", ")
                )
            };
        }
        let point = |value: &serde_json::Value| -> [f64; 3] {
            std::array::from_fn(|axis| value[axis].as_f64().unwrap_or(0.0))
        };
        let listed: Vec<String> = reply[0]["neighbors"]
            .as_array()
            .into_iter()
            .flatten()
            .take(12)
            .map(|neighbor| {
                let normal = point(&neighbor["normal"]);
                format!(
                    "{} (normal ({:.2}, {:.2}, {:.2}); {})",
                    neighbor["face_id"].as_str().unwrap_or("?"),
                    normal[0],
                    normal[1],
                    normal[2],
                    crate::geometry::axis_extent(
                        point(&neighbor["bounds"]["min"]),
                        point(&neighbor["bounds"]["max"])
                    )
                )
            })
            .collect();
        if listed.is_empty() {
            String::new()
        } else {
            format!(
                " Faces next to the reference you could pick instead: {}.",
                listed.join("; ")
            )
        }
    }

    /// The two endpoints of a picked STL edge segment.
    async fn picked_mesh_edge(
        &self,
        actor: &str,
        workspace_id: &str,
        edge: &crate::tools::Entity,
    ) -> Result<[DVec3; 2]> {
        if !edge.entity_id.starts_with("edge:") {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Pick an edge of the STL, not a face or the whole part",
            ));
        }
        let reply = self
            .query_as_actor(
                actor,
                workspace_id,
                &edge.revision,
                "mesh_edge_segments",
                serde_json::json!({"entities": [edge]}),
            )
            .await?;
        let point = |value: &serde_json::Value| -> Option<DVec3> {
            let items = value.as_array()?;
            (items.len() == 3).then(|| {
                DVec3::new(
                    items[0].as_f64().unwrap_or(f64::NAN),
                    items[1].as_f64().unwrap_or(f64::NAN),
                    items[2].as_f64().unwrap_or(f64::NAN),
                )
            })
        };
        match (point(&reply[0][0]), point(&reply[0][1])) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => Ok([a, b]),
            _ => Err(Error::domain(
                "INVALID_GEOMETRY",
                "The picked edge has no endpoints",
            )),
        }
    }

    /// Drag a picked edge onto another edge, a face's plane, a point or an offset.
    pub(crate) async fn move_mesh_edge(
        &self,
        actor: &str,
        args: MoveMeshEdge,
    ) -> Result<StagedSelectionEdit> {
        use crate::mesh_edit::EdgeTarget;
        let targets = usize::from(args.to_edge.is_some())
            + usize::from(args.to_face.is_some())
            + usize::from(args.to_point.is_some())
            + usize::from(args.offset_mm.is_some());
        if targets != 1 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Pass exactly one of to_edge, to_face, to_point or offset_mm",
            ));
        }
        for entity in std::iter::once(&args.edge)
            .chain(args.to_edge.iter())
            .chain(args.to_face.iter())
        {
            if entity.instance_id != args.edge.instance_id {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Every pick must be on the same STL",
                ));
            }
            if entity.revision != args.expected_base_revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "A pick belongs to another revision than expected_base_revision",
                ));
            }
        }
        let [start, end] = self
            .picked_mesh_edge(actor, &args.workspace_id, &args.edge)
            .await?;
        let target = if let Some(other) = &args.to_edge {
            let [from, to] = self
                .picked_mesh_edge(actor, &args.workspace_id, other)
                .await?;
            EdgeTarget::Edge {
                start: from.to_array(),
                end: to.to_array(),
            }
        } else if let Some(face) = &args.to_face {
            let face = self.picked_mesh_face(actor, &args.workspace_id, face).await?;
            EdgeTarget::Plane {
                point: face.center.to_array(),
                normal: face.normal.to_array(),
            }
        } else if let Some(point) = args.to_point {
            EdgeTarget::Point { point }
        } else {
            EdgeTarget::Offset {
                offset_mm: args.offset_mm.unwrap_or_default(),
            }
        };
        let operation = crate::mesh_edit::MeshEditOperation::MoveEdge {
            edge_start: start.to_array(),
            edge_end: end.to_array(),
            target,
            direction: args.direction,
        };
        // An edge pick carries its `edge:{index}` alias; only a face has a
        // surface signature, so the edge records its endpoints alone.
        let pick = features::MeshPick {
            alias: args.edge.entity_id.clone(),
            signature: None,
        };
        let mut staged = self
            .stage_mesh_edit_picked(
                actor,
                StageMeshEdit {
                    workspace_id: args.workspace_id,
                    expected_base_revision: args.expected_base_revision,
                    instance_id: args.edge.instance_id,
                    operations: vec![operation.clone()],
                },
                &[Some(pick)],
            )
            .await?;
        if let crate::mesh_edit::MeshEditOperation::MoveEdge {
            edge_start,
            edge_end,
            target,
            direction,
        } = &operation
            && let Some(moved) =
                crate::mesh_move_edge::describe(*edge_start, *edge_end, target, *direction)
        {
            staged.change.reading = format!("{moved} {}", staged.change.reading);
        }
        Ok(StagedSelectionEdit { staged, operation })
    }

    /// After Undo past Replace Original, put the retained prior source back.
    pub(crate) async fn restore_replaced_mesh_source(
        &self,
        workspace_id: &str,
        entry: &str,
        inputs: &crate::Inputs,
    ) -> Result<()> {
        let Some(asset) = portable::mesh_edit_key(entry) else {
            return Ok(());
        };
        let Some(record) = inputs.mesh_edits.get(&asset) else {
            return Ok(());
        };
        let directory = {
            let workspaces = self.workspace(workspace_id).await?;
            let Some(binding) = workspaces
                .get(workspace_id)
                .and_then(|workspace| workspace.stored.project.as_ref())
            else {
                return Ok(());
            };
            binding.directory.clone()
        };
        let entry = entry.to_owned();
        let source_digest = record.source_digest.clone();
        blocking(move || portable::restore_mesh_source(&directory, &entry, &source_digest)).await
    }

    /// Write the active edited mesh over the Explorer source STL, keep the prior
    /// bytes for undo, and rebuild so the watcher treats the file as current.
    pub(crate) async fn replace_mesh_original(
        &self,
        actor: &str,
        args: ReplaceMeshOriginal,
    ) -> Result<ReplacedMeshOriginal> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        let directory = {
            let workspaces = self.workspace(&args.workspace_id).await?;
            self.ensure_actor_active(actor)?;
            workspaces
                .get(&args.workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?
                .stored
                .project
                .as_ref()
                .ok_or_else(|| {
                    Error::domain(
                        "INVALID_REQUEST",
                        "Save this model to a project folder first",
                    )
                })?
                .directory
                .clone()
        };
        let (entry, asset, source_digest, mesh_digest, operations) = {
            let workspaces = self.workspace(&args.workspace_id).await?;
            let current = workspaces[&args.workspace_id].stored.current_revision();
            if current.id != args.expected_base_revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let (entry, digest) = crate::project_entry::stl_model_asset(&current.inputs)
                .filter(|_| crate::stl_model::is_mesh(&current.model))
                .ok_or_else(|| {
                    Error::domain(
                        "UNSUPPORTED_OPERATION",
                        "Open a standalone STL with an active mesh edit",
                    )
                })?;
            let asset = portable::mesh_edit_key(&entry).ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "This replace requires a managed project STL",
                )
            })?;
            let record = current.inputs.mesh_edits.get(&asset).ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "There is no edited mesh to write over the source STL",
                )
            })?;
            if current.inputs.assets.get(&asset) != Some(&record.mesh_digest)
                || digest != record.mesh_digest
            {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "The open mesh does not match its edit record",
                ));
            }
            if record.source_digest == record.mesh_digest {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "The source STL already matches the edited mesh",
                ));
            }
            (
                entry,
                asset,
                record.source_digest.clone(),
                record.mesh_digest.clone(),
                record.operations.clone(),
            )
        };
        let blobs = self.root.join("blobs");
        let entry_for_write = entry.clone();
        let source_for_write = source_digest.clone();
        let mesh_for_write = mesh_digest.clone();
        let directory_for_write = directory.clone();
        blocking(move || {
            if !portable::valid_hash(&source_for_write) || !portable::valid_hash(&mesh_for_write) {
                return Err(Error::domain("INVALID_GEOMETRY", "Invalid STL digest"));
            }
            let source_path = portable::checked_path(&directory_for_write, &entry_for_write)?;
            let on_disk = portable::read_bounded(&source_path, portable::ASSET_LIMIT)?;
            let on_disk_hash = portable::bytes_hash(&on_disk);
            if on_disk_hash != source_for_write {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The source STL changed on disk. Save the edited mesh separately before replacing the original.",
                ));
            }
            let edited = portable::read_bounded(&blobs.join(&mesh_for_write), portable::ASSET_LIMIT)?;
            if portable::bytes_hash(&edited) != mesh_for_write {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Managed edited STL digest mismatch",
                ));
            }
            if crate::mates::types::Mesh::from_binary_stl(&edited).is_none() {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Edited STL is not a readable mesh",
                ));
            }
            portable::retain_mesh_source(&directory_for_write, &source_for_write, &on_disk)?;
            // Write beside the source first, validate, then replace atomically.
            let temporary = format!("{entry_for_write}.cadpad-replace-tmp");
            portable::atomic_write(&directory_for_write, &temporary, &edited)?;
            let written = portable::read_bounded(
                &portable::checked_path(&directory_for_write, &temporary)?,
                portable::ASSET_LIMIT,
            )?;
            if portable::bytes_hash(&written) != mesh_for_write
                || crate::mates::types::Mesh::from_binary_stl(&written).is_none()
            {
                let _ = std::fs::remove_file(portable::checked_path(
                    &directory_for_write,
                    &temporary,
                )?);
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Replacement STL failed validation",
                ));
            }
            crate::platform::rename(
                portable::checked_path(&directory_for_write, &temporary)?,
                portable::checked_path(&directory_for_write, &entry_for_write)?,
            )
            .map_err(|error| Error::domain("IO_ERROR", error.to_string()))?;
            Ok(())
        })
        .await?;

        let draft_id = {
            let mut workspaces = self.workspace(&args.workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let stored = &mut workspaces.get_mut(&args.workspace_id).unwrap().stored;
            if stored.current != args.expected_base_revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let mut draft = Self::input_draft(
                stored.current_revision().inputs.clone(),
                &stored.current,
                actor,
            );
            draft
                .inputs
                .assets
                .insert(asset.clone(), mesh_digest.clone());
            let mut next_operations = operations;
            if let Some(list) = next_operations.as_array_mut() {
                list.push(serde_json::json!({
                    "kind": "replace_original",
                    "previous_source_digest": source_digest,
                }));
            } else {
                next_operations = serde_json::json!([{
                    "kind": "replace_original",
                    "previous_source_digest": source_digest,
                }]);
            }
            let mut record = draft
                .inputs
                .mesh_edits
                .remove(&asset)
                .unwrap_or_else(|| portable::MeshEditRecord::untouched(&mesh_digest));
            record.push_replace_original(next_operations);
            draft.inputs.mesh_edits.insert(asset, record);
            self.validate_asset_budget(&draft.inputs).await?;
            portable::validate_inputs(&draft.inputs)?;
            let mut next = stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            *stored = next;
            draft.id
        };
        let job = self
            .build(
                &args.workspace_id,
                &args.expected_base_revision,
                &draft_id,
                actor,
            )
            .await?;
        Ok(ReplacedMeshOriginal {
            entry,
            job_id: job.id,
            previous_source_sha256: source_digest,
            source_sha256: mesh_digest,
        })
    }

    /// Stage an STL asset transform and queue a rebuild. Returns the build Job.
    pub async fn transform_mesh(&self, actor: &str, args: TransformMesh) -> Result<Job> {
        if args.asset.len() > 512 || !args.asset.to_ascii_lowercase().ends_with(".stl") {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "transform_mesh only applies to .stl assets; edit the native model or source for BRep parts",
            ));
        }
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        let _publication = self.blob_publication.read().await;
        let (matrix, flip) = compose(&args)?;
        let (key, digest) = {
            let workspaces = self.workspace(&args.workspace_id).await?;
            self.ensure_actor_active(actor)?;
            let ws = workspaces
                .get(&args.workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != args.expected_base_revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let current = ws.stored.current_revision();
            let key = resolve_asset_key(&current.inputs.assets, &args.asset)?.to_string();
            let source_digest = current.inputs.assets[&key].clone();
            if !portable::valid_hash(&source_digest) {
                return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
            }
            let blobs = self.root.join("blobs");
            let blob = portable::read_bounded(&blobs.join(&source_digest), portable::ASSET_LIMIT)?;
            if portable::bytes_hash(&blob) != source_digest {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "Managed asset digest mismatch",
                ));
            }
            let triangles = blocking(move || read_triangles(&blob)).await?;
            let transformed = blocking(move || {
                let mut out = Vec::with_capacity(triangles.len());
                for mut triangle in triangles {
                    if flip {
                        triangle.swap(1, 2);
                    }
                    for vertex in &mut triangle {
                        *vertex = matrix
                            .transform_point3(DVec3::from_array(*vertex))
                            .to_array();
                    }
                    out.push(triangle);
                }
                write_stl_binary(&out)
            })
            .await?;
            let digest = portable::bytes_hash(&transformed);
            self.publish_asset_blob(digest.clone(), transformed).await?;
            (key, digest)
        };
        // Stage the new digest under the same asset key, then build.
        let draft = {
            let mut workspaces = self.workspace(&args.workspace_id).await?;
            let ws = workspaces
                .get_mut(&args.workspace_id)
                .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown workspace"))?;
            if ws.stored.current != args.expected_base_revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "Expected base is no longer current",
                ));
            }
            let mut draft = if let Some(draft_id) = args.draft_id.as_deref() {
                let draft = ws.stored.drafts.load(draft_id).await?;
                if draft.actor != actor || draft.base_revision != args.expected_base_revision {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        "Draft ownership or base mismatch",
                    ));
                }
                draft.as_ref().clone()
            } else {
                Self::input_draft(
                    ws.stored.current_revision().inputs.clone(),
                    &args.expected_base_revision,
                    actor,
                )
            };
            draft.restore_revision = None;
            if let Some(record) = draft.inputs.mesh_edits.get_mut(&key) {
                let input_digest = record.mesh_digest.clone();
                record.push_step(
                    "transform_mesh",
                    transform_operations(&args),
                    &input_digest,
                    &digest,
                );
            }
            draft.inputs.assets.insert(key, digest);
            self.validate_asset_budget(&draft.inputs).await?;
            portable::validate_inputs(&draft.inputs)?;
            let mut next = ws.stored.clone();
            next.drafts.insert(draft.id.clone(), draft.clone());
            self.persist(&next).await?;
            ws.stored = next;
            draft
        };
        self.build(
            &args.workspace_id,
            &args.expected_base_revision,
            &draft.id,
            actor,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(top: f64) -> crate::mates::types::Mesh {
        let vertices = (0..8)
            .map(|i| {
                DVec3::new(
                    (i & 1) as f64 * 10.0,
                    ((i >> 1) & 1) as f64 * 10.0,
                    if i & 4 == 0 { 0.0 } else { top },
                )
            })
            .collect();
        let triangles = vec![
            [0, 2, 1],
            [1, 2, 3],
            [4, 5, 6],
            [5, 7, 6],
            [0, 1, 4],
            [1, 5, 4],
            [2, 6, 3],
            [3, 6, 7],
            [0, 4, 2],
            [2, 4, 6],
            [1, 3, 5],
            [3, 7, 5],
        ];
        crate::mates::types::Mesh {
            vertices,
            triangles,
        }
    }

    #[test]
    fn mesh_change_measures_how_far_the_surface_moved() {
        let change = mesh_change(&cube(10.0), &cube(9.8));
        assert!((change.max_deviation_mm - 0.2).abs() < 1e-5, "{change:?}");
        assert_eq!(change.changed_facets, 10);
        assert!(change.reading.contains("0.200 mm"));
        assert!(change.reading.contains("frame capture_views"));
        let none = mesh_change(&cube(10.0), &cube(10.0));
        assert_eq!(none.changed_facets, 0);
        assert_eq!(none.max_deviation_mm, 0.0);
        assert!(none.changed_bounds_min_mm.is_none());
    }

    fn args() -> TransformMesh {
        TransformMesh {
            workspace_id: String::new(),
            expected_base_revision: String::new(),
            draft_id: None,
            asset: "assets/part.stl".into(),
            translate: None,
            rotate: None,
            scale: None,
            mirror_axis: None,
        }
    }

    #[test]
    fn compose_requires_an_operation() {
        assert!(compose(&args()).is_err());
    }

    #[test]
    fn compose_rejects_zero_scale() {
        let mut a = args();
        a.scale = Some([1.0, 0.0, 1.0]);
        assert!(compose(&a).is_err());
    }

    #[test]
    fn mirror_axis_flips_winding_on_single_axis() {
        let mut a = args();
        a.mirror_axis = Some(MirrorAxis::X);
        let (_, flip) = compose(&a).unwrap();
        assert!(flip);
        let mut b = args();
        b.scale = Some([-1.0, -1.0, 1.0]);
        let (_, flip) = compose(&b).unwrap();
        assert!(!flip, "two negative axes preserve winding");
    }

    #[test]
    fn stl_roundtrip_preserves_geometry() {
        let triangles = [
            [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
            [[10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
        ];
        let bytes = write_stl_binary(&triangles).unwrap();
        let back = read_triangles(&bytes).unwrap();
        assert_eq!(back.len(), 2);
        for (want, got) in triangles.iter().zip(back.iter()) {
            for (w, g) in want.iter().zip(got.iter()) {
                for axis in 0..3 {
                    assert!((w[axis] - g[axis]).abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn transform_scales_and_translates() {
        let triangles = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let bytes = write_stl_binary(&triangles).unwrap();
        let read = read_triangles(&bytes).unwrap();
        let (matrix, flip) = {
            let mut a = args();
            a.scale = Some([2.0, 2.0, 2.0]);
            a.translate = Some([10.0, 0.0, 0.0]);
            compose(&a).unwrap()
        };
        assert!(!flip);
        let out: Vec<[[f64; 3]; 3]> = read
            .iter()
            .map(|t| t.map(|v| matrix.transform_point3(DVec3::from_array(v)).to_array()))
            .collect();
        assert_eq!(out[0][1], [12.0, 0.0, 0.0]);
    }
}
