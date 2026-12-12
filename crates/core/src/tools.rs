//! Versioned shared tool contracts and explicit transport projections. Actor identity comes exclusively
//! from the authenticated transport's ToolContext, never model-generated JSON.
use crate::{Core, Error, Result};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 1;
const DEFAULT_JOB_WAIT_MS: u64 = 30_000;
const MAX_JOB_WAIT_MS: u64 = 30_000;
pub struct ToolContext {
    pub actor: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSection {
    Model,
    Parameters,
    Annotations,
    Mechanism,
    Motion,
    Activity,
    Recordings,
    Assets,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetProject {
    pub workspace_id: Option<String>,
    /// Optional list of heavy sections to include (`model`, `parameters`, `annotations`, `mechanism`, `motion`, `activity`, `recordings`, `assets`). Omit for full project context; pass `[]` for a lightweight header (revision, files, status) when polling.
    pub sections: Option<Vec<ProjectSection>>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadSource {
    workspace_id: String,
    version: String,
    path: String,
    /// Request a bounded page even when no pagination arguments are supplied.
    paged: Option<bool>,
    /// One-based first line. Defaults to 1.
    start_line: Option<usize>,
    /// Maximum lines to read (1–200). Defaults to 80.
    max_lines: Option<usize>,
    /// UTF-8 byte offset within the first line. Use next_byte_offset from a previous page.
    byte_offset: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
struct SourceLines {
    path: String,
    hash: String,
    source: String,
    start_line: usize,
    byte_offset: usize,
    next_line: Option<usize>,
    next_byte_offset: usize,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchCursor {
    path: String,
    line: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchSource {
    workspace_id: String,
    version: String,
    path: Option<String>,
    cursor: Option<SearchCursor>,
    /// Case-sensitive literal text within a single line.
    query: String,
    /// One-based first line to search. Defaults to 1.
    start_line: Option<usize>,
    /// Maximum matching lines (1–50). Defaults to 20.
    max_matches: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
struct SourceMatch {
    path: String,
    /// Whole-part references published at this exact source location in the current revision.
    entities: Vec<Entity>,
    line: usize,
    /// Zero-based UTF-8 byte offset of the first match on this line.
    byte_offset: usize,
    /// Bounded excerpt around the first match.
    preview: String,
}

#[derive(Serialize, JsonSchema)]
struct SourceMatches {
    path: Option<String>,
    hash: Option<String>,
    next_cursor: Option<SearchCursor>,
    matches: Vec<SourceMatch>,
    next_line: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindSymbol {
    workspace_id: String,
    version: String,
    /// Exact, case-sensitive Python identifier, for example make_slab.
    symbol: String,
    /// Optional project-relative Python path to search.
    path: Option<String>,
    kind: Option<SymbolKind>,
    /// Maximum matches (1–50). Defaults to 20.
    max_matches: Option<usize>,
    /// Use next_cursor with the same version, symbol, path and kind.
    cursor: Option<SymbolCursor>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SymbolKind {
    Definition,
    Import,
    Call,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SymbolCursor {
    path: String,
    skip: usize,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct SymbolHit {
    path: String,
    line: usize,
    /// Zero-based UTF-8 byte column.
    byte_column: usize,
    kind: SymbolKind,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct SymbolReply {
    matches: Vec<SymbolHit>,
    /// Up to 20 parser diagnostics from the scanned portion of the page.
    diagnostics: Vec<String>,
    next_cursor: Option<SymbolCursor>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateSource {
    pub workspace_id: String,
    pub expected_base_revision: String,
    pub draft_id: Option<String>,
    pub changes: BTreeMap<String, String>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
pub struct SourceContent {
    pub path: String,
    pub source: String,
    pub hash: String,
}
#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum SourceReply {
    Page(SourceLines),
    Full(SourceContent),
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct ChangedSource {
    pub path: String,
    /// UTF-8 byte length, rather than a character count.
    pub bytes: usize,
    pub hash: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
pub struct SourceUpdate {
    pub id: String,
    pub base_revision: String,
    /// All draft files differing from the base, including earlier edits.
    pub changed_files: Vec<ChangedSource>,
    /// Original hashes of the base revision's files.
    pub source_hashes: BTreeMap<String, String>,
    pub actor: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub workspace_id: String,
    pub expected_base_revision: String,
    pub draft_id: String,
    /// Optional long-poll duration in milliseconds (0–30000). Defaults to 30000 so builds finish in one call; pass 0 to return the queued job immediately.
    pub wait_ms: Option<u64>,
    /// Include raw worker stdout/stderr logs in diagnostics when the build finishes within wait_ms. Defaults to false on succeeded builds and true on failed or cancelled builds.
    pub include_logs: Option<bool>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub workspace_id: String,
    pub job_id: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetJob {
    pub workspace_id: String,
    pub job_id: String,
    /// Optional long-poll duration in milliseconds (0–30000). Defaults to 30000 so calls wait for completion instead of rapid polling; pass 0 for a non-blocking status check.
    pub wait_ms: Option<u64>,
    /// Include raw worker stdout/stderr logs in diagnostics. Defaults to false on succeeded jobs (non-empty logs are indicated via logs_omitted/logs_bytes) and true on failed or cancelled jobs.
    pub include_logs: Option<bool>,
}
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub revision: String,
    pub instance_id: String,
    pub entity_id: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Inspect {
    pub workspace_id: String,
    pub revision: String,
    pub entities: Vec<Entity>,
    pub query: Option<String>,
    pub pose_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_names: Option<bool>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TraceMeshEdges {
    workspace_id: String,
    revision: String,
    /// One to sixteen selected STL edges, in selection order.
    entities: Vec<Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TracePartSource {
    workspace_id: String,
    revision: String,
    instance_id: String,
}

#[derive(Serialize, JsonSchema)]
struct PartSourceTrace {
    revision: String,
    instance_id: String,
    /// Known component publication site. This is not face or edge provenance.
    publication: Option<crate::geometry::SourceLocation>,
    /// Asset path when the linked source is a mesh or CAD exchange file.
    asset_path: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TraceCadEdge {
    workspace_id: String,
    revision: String,
    /// Pass the current pose version for a moving model.
    pose_version: Option<u64>,
    /// One to sixteen native edge references.
    entities: Vec<Entity>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MatchMeshEdge {
    /// Workspace containing the selected STL edges.
    workspace_id: String,
    revision: String,
    entities: Vec<Entity>,
    /// Workspace containing the corresponding native CAD model or STEP file.
    target_workspace_id: String,
    target_revision: String,
    target_instance_id: String,
    target_pose_version: Option<u64>,
    /// Maximum sampled point-to-curve distance, in millimetres. Defaults to 0.15.
    tolerance_mm: Option<f64>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct CadOperationSite {
    file: String,
    line: u64,
    operation: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct CadIncidentFace {
    face_id: String,
    surface_type: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct CadEdgeTrace {
    reference: Entity,
    curve_type: String,
    length_mm: f64,
    incident_face_count: usize,
    incident_faces: Vec<CadIncidentFace>,
    /// Observed operation whose returned edge shares the published topology identity.
    operation: Option<CadOperationSite>,
    publication: Option<crate::geometry::SourceLocation>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct CadEdgeTraceReply {
    revision: String,
    accuracy: crate::geometry::Accuracy,
    units: crate::geometry::Units,
    edges: Vec<CadEdgeTrace>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct CadEdgeCandidate {
    reference: Entity,
    max_sample_distance_mm: f64,
    curve_type: String,
    operation: Option<CadOperationSite>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct MeshEdgeMatch {
    candidate_count: usize,
    candidates: Vec<CadEdgeCandidate>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct MeshEdgeMatchResult {
    target_revision: String,
    target_pose_version: u64,
    tolerance_mm: f64,
    /// One result per source entity, in the same order. Multiple candidates mean the match is ambiguous.
    matches: Vec<MeshEdgeMatch>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParameter {
    pub workspace_id: String,
    pub expected_base_revision: String,
    pub parameter_id: String,
    pub value: f64,
    pub unit: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub workspace_id: String,
    pub revision: String,
    pub format: String,
    pub pose_version: Option<u64>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Undo {
    pub workspace_id: String,
    pub expected_current_revision: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckPrintability {
    pub workspace_id: String,
    /// Must be the current committed revision.
    pub revision: String,
    pub pose_version: Option<u64>,
    /// fdm | resin | sla | generic. Defaults to fdm.
    pub process: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetSelection {
    pub workspace_id: String,
    /// Request on-demand tracing; the worker rejects any replay that changes
    /// the exact committed geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_names: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAnnotation {
    pub workspace_id: String,
    pub expected_base_revision: String,
    pub annotation: crate::annotations::Annotation,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteAnnotation {
    pub workspace_id: String,
    pub expected_base_revision: String,
    pub annotation_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// Structured content after an MCP image/resource adapter transformation.
    /// Absent when the native and MCP shapes are identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_output_schema: Option<Value>,
}
/// Machine-readable execution failure. Non-domain errors omit details.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ToolFailure {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}
/// MCP keeps isError outside structuredContent; both structured variants must
/// satisfy outputSchema. Native dispatch still returns Result, without wrapping.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum StructuredResult<T> {
    Success(T),
    Failure(ToolFailure),
}
fn result_schema<T: JsonSchema>() -> Value {
    let schema = schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<StructuredResult<T>>();
    let mut value = serde_json::to_value(schema).expect("output schema serialization");
    value["type"] = json!("object");
    value
}
fn spec<T: JsonSchema>(name: &str, description: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema: serde_json::to_value(schema_for!(T)).expect("schema serialization"),
        output_schema: None,
        mcp_output_schema: None,
    }
}
/// What every requirement tool shares (spec §8).
const REQUIREMENTS_INTRO: &str = "Requirements are compiled, checkable design statements for a project (for example \"the lid never touches the base through its whole travel\"): each compiles into an exact plan of geometric checks that the user reviews and approves in the app, and runs only when the user asks (never automatically after an edit or a new requirement). Requirements belong to the project; any of its workspaces addresses the same catalog. There is no approve tool: only the user approves, in the app.";
/// How to draft a requirement (spec §8), on compile and save.
const REQUIREMENTS_DRAFTING: &str = "Drafting loop: list_requirements first; turn the user's prose into IR against get_requirement_schema, keeping @[Label](entry#builder) chips as written, with `source` on every number (text, model, library or inferred); compile_requirement; fix every diagnostic whose fix is edit_ir by applying its edits; for ask_user and E_VAGUE save the draft with its diagnostics so the app can show each question and its suggested answers; record the user's answers in the IR; for edit_source propose the source change (a claim that names parts of more than one model gets an assembly skeleton: it lists each tagged model's parts and features, the origin= each part must record and the show(place(...), origin=...) form, so create that assembly and then retarget the claim to its parts); when compile is ok, save_requirement_draft, then tell the user to review the print and approve it. Chips map to assembly parts and are verified on every build: the covered part must record the tagged entry#builder as its origin and agree on shared parameters, so a missing or wrong origin is E_BIND_CHIP_MISMATCH with the origin= argument to add. Before writing a claim that names more than one model, call list_checks_between_models with them: it says, from the compiler, which rules are checkable between them and how, so choose the rule whose summary matches what the user meant instead of assuming. A claim checked placed_together (a model file, STL or STEP, with another model) needs the models placed, not an assembly; use no_overlap for interference when a part fits in a slot, pocket or hole. Thread engagement and motion need separate evidence. Use inspect_assembly_pose to check several relationships at a single stored pose. For such a claim, say how they go together on the claim rather than in feature names: placement \"end_to_end\" for \"their ends together / in a line\", placement_faces [{model, face}] for faces the user named or selected, with face ids from resolved chips, inspect_placement_selection, describe_model_faces or find_model_face. Several fixed faces can bound a slot. The compiler keeps each such face by identity and re-identifies it on every compile, so the requirement survives model changes; a face that cannot be found again (removed, or several equally good matches) fails the requirement with E_FACE_UNIDENTIFIED: report its reason and ask the user to pick the face again, never substitute another. A referenced place()ment becomes an inferred seated claim in the print; a raw-transform placement that no contact claim verifies warns W_PLACEMENT_UNVERIFIED. Never invent numbers: a clearance, tolerance or size comes from the user's text, the model or the library, otherwise propose it marked inferred and say so. Never edit, approve or weaken an approved requirement: saving over an approved requirement only creates a draft that stays needs_review until the user approves it, and the approved version keeps running. Up to 64 requirements, 1 MiB each, within the 8 MiB catalog.";
/// How to run a requirement (spec §8), on the run tools.
const REQUIREMENTS_RUNNING: &str = "Evaluates the approved version of one requirement; approval is required first. Call it only when the user asks for a run: after design edits, report that results are pending instead of running them. Inconclusive means nothing is claimed for a check that hit its time limit. Explain a result only from the requirement's print and the result. When a requirement fails, report it plainly and propose fixes; do not change geometry just to make it pass unless the user asks. Geometry only; this is not a certification.";
fn requirement_spec<T: JsonSchema>(name: &str, description: &str, guide: &str) -> ToolSpec {
    spec::<T>(
        name,
        &format!("{description} {REQUIREMENTS_INTRO} {guide}")
            .trim_end()
            .to_owned(),
    )
}
fn build_definitions() -> Vec<ToolSpec> {
    let mut tools = vec![
        spec::<GetProject>(
            "get_project",
            "List workspaces, or inspect one explicit workspace and its committed revision, parameters, parts and activity. Prefer passing sections (for example sections=[] for a lightweight header when polling, or only the specific sections you need) instead of omitting sections, which returns the full project payload.",
        ),
        spec::<GetSelection>(
            "get_selection",
            "Get the current revision-scoped selection, semantic labels, units and bounded exact part context. Entities are in the user's selection order; with several, the viewport badges them A, B, C…. Parts include the component source file and show() line when known. Set history_names=true to request on-demand history tracing; names are returned only when a replay reproduces the exact committed geometry. Expired references are reported instead of relocated silently.",
        ),
        spec::<crate::views::CaptureViews>(
            "capture_views",
            "Capture PNGs from the connected viewport at the explicit workspace, revision and pose. By default capture one to four preset views (default iso/front/right/top, 640×480) and save a temporary baseline. Returns labeled images, camera/pose context and capture_id for compare_views; only the last eight sets are retained across the app. Set single=true for a standalone PNG with numeric context and no baseline. In single mode omit views, optionally pass camera or camera_preset, or use the current camera; default size is 1024×768. Both modes accept width, height, dimension visibility and optional entities from search_source or get_selection to highlight in the PNG. Highlights are revision-scoped; comparisons across revisions retain them only in the baseline image. Images are not authoritative measurements.",
        ),
        spec::<crate::views::CompareViews>(
            "compare_views",
            "Compare the current model against a capture_views baseline owned by this session/workspace. Reuses baseline cameras, dimensions and image sizes; returns labeled before/after PNG pairs and revision/pose metadata. Capture the baseline before editing; historical revisions cannot be rendered on demand. Camera stays fixed, so enlarged geometry may extend outside the frame.",
        ),
        spec::<crate::attachments::ViewAttachments>(
            "view_attachments",
            "Return the images the user attached to their message. The message names an attachment_id (att_…) when it has images; call this before answering and look at every image. Images are reference material, not authoritative measurements.",
        ),
        spec::<crate::views::SetDimensions>(
            "set_dimensions",
            "Set transient dimension visibility and selected/pinned/all-visible scope in the connected viewport. This does not create or edit saved annotation definitions.",
        ),
        spec::<crate::views::RedrawCanvas>(
            "redraw_canvas",
            "Re-present the connected viewport for the current workspace revision and ask the app to re-check the saved project folder for externally edited files. Edits to project Python sources or managed STL assets are detected and reloaded through the normal external-change path, so the canvas updates once the resulting build commits; conflicting files are reported for review rather than overwritten. The acknowledgement only confirms the scene was re-presented, not that a reload finished: poll get_project for a new revision and use capture_views to verify the visible result. Use update_source and build for model edits made through Cadpad tools; this tool never changes the design revision itself.",
        ),
        spec::<ReadSource>(
            "read_source",
            "Read a project-relative Python file from a revision, editable draft, or immutable job snapshot, with its content hash. With no paging options, return the full file. For large files or a known line, set paged=true or pass start_line, max_lines, or byte_offset to read up to 8 KiB (default starting line 1 and 80 lines, maximum 200 lines). Continue with next_line as start_line and next_byte_offset as byte_offset; null next_line means the end. Use search_source to locate literal text first.",
        ),
        spec::<SearchSource>(
            "search_source",
            "Search project Python sources for case-sensitive literal text. Optionally restrict to one path. Pass next_cursor as cursor to continue. File-scoped searches also support next_line. For current-revision hits at known publication sites, entities contains whole-part references usable directly with inspect.",
        ),
        spec::<FindSymbol>(
            "find_symbol",
            "Find an exact Python identifier across a project revision, draft, or job snapshot. Reports function/class definitions, imports including aliases, and calls by name or attribute, without executing project code. Optional path and kind narrow the search. Results are syntactic candidates and do not resolve dynamic dispatch. Use read_source with start_line at a hit and pass next_cursor as cursor to scan more files or matches, even if the current page has no hits.",
        ),
        spec::<SetAnnotation>(
            "set_annotation",
            "Save or repair an individual pinned dimension, then rebuild as an undoable revision. Anchors use named instances, local points/bounds or unique semantic features, never stale face indices. Values regenerate; unresolved anchors are marked broken without stale numbers. Lengths remain mm and three-anchor angles remain radians; angle display requires deg/rad, length display mm/cm/m/in. Format controls display only.",
        ),
        spec::<DeleteAnnotation>(
            "delete_annotation",
            "Remove one saved annotation in an undoable revision and return a build job.",
        ),
        spec::<UpdateSource>(
            "update_source",
            "Stage full file replacements in a candidate draft. Does not execute or alter the committed scene. Relative Python paths only; no implicit deletion.",
        ),
        spec::<crate::project_files::MoveFile>(
            "move_file",
            "Move or rename one regular file on disk within an explicit saved project (macOS). Use project-relative source and destination paths. The destination directory must exist. Absolute paths, traversal, links, Cadpad metadata and overwrites are refused. The move takes effect immediately on disk; imports, file references and the committed revision are unchanged.",
        ),
        spec::<crate::project_files::CreateDirectory>(
            "create_directory",
            "Create one empty directory on disk within an explicit saved project (macOS). Use a project-relative path with an existing parent directory. Rejects absolute paths, traversal, symbolic links, Cadpad metadata and existing destinations.",
        ),
        spec::<Build>(
            "build",
            "Build an immutable draft snapshot in a separate worker and wait up to wait_ms (default 30000, max 30000; pass 0 to return immediately) for completion. Only valid success on an unchanged base commits. Succeeded builds omit raw worker logs by default (pass include_logs=true to fetch them). If still queued or running when wait_ms elapses, follow up with get_job or cancel_job. The job's diagnostics.auto_edit records whether the edit was naming/metadata only or changed geometry.",
        ),
        spec::<crate::recovery::RepairDisplay>(
            "repair_display",
            "Restore missing/corrupt display buffers in a cancellable job, with explicit workspace and current revision. Reuses a live native worker or rebuilds committed inputs without tessellation, verifies exact geometry/publication fingerprints, then regenerates buffers. Does not change design revision, saved state or live poses. A changed recovery result fails and requires an explicit new build revision; context reads never execute model code for cache repair. Returns the ordinary job contract; use get_job/cancel_job.",
        ),
        spec::<GetJob>(
            "get_job",
            "Poll or long-poll build state and bounded diagnostics. Defaults to waiting up to 30000 ms for completion (pass wait_ms=0 for a non-blocking check, up to 30000). Succeeded jobs omit raw worker logs by default (reporting logs_omitted/logs_bytes when non-empty); pass include_logs=true to fetch them. snapshot_id identifies the durable immutable inputs readable through read_source; draft_id remains the editable repair target. Failed drafts and original job snapshots survive recovery. A succeeded build's diagnostics.auto_edit is {\"decision\":\"apply\"} when every part's geometry hash is unchanged (the edit only renamed parts or changed metadata) or {\"decision\":\"needs_review\",\"reason\":...} when geometry moved.",
        ),
        spec::<Job>(
            "cancel_job",
            "Request cancellation. Poll until terminal state; cancellation is complete only after native execution stops.",
        ),
        spec::<Inspect>(
            "inspect",
            "Query CAD or STL mesh properties and distances between revision-scoped entities. The result reports exact CAD or mesh accuracy. Coordinates and lengths are millimetres; quaternions use xyzw.",
        ),
        spec::<TraceMeshEdges>(
            "trace_mesh_edges",
            "Use when the user asks what selected STL edges separate. Pass one to sixteen edge references from the message or get_selection, in the same order and with their current revision. Returns endpoints in part-local millimetres, incident face IDs and normals, and the unsigned angle between two incident facet planes in degrees. Classifies each edge as open, coplanar, crease, or non-manifold. The result describes mesh topology and cannot establish which CAD operation made the edge.",
        ),
        spec::<MatchMeshEdge>(
            "match_mesh_edge",
            "Match selected STL segments against one instance in a corresponding native CAD or STEP revision. Pass STL edge references, an explicit target workspace, revision and instance, and its current pose version if moving. The mesh and posed CAD model must already share millimetre coordinates. Ranks up to five candidates by the maximum of five sampled distances to exact curves. Zero candidates means no match within tolerance; multiple candidates are ambiguous. A geometric match does not establish shared build history. Candidates include an observed Python operation site when available. Use trace_cad_edge for native face adjacency.",
        ),
        spec::<TraceCadEdge>(
            "trace_cad_edge",
            "Trace selected native CAD edges to their incident BRep faces and any observed Python operation that returned the surviving edge topology. Use edge references from get_selection or match_mesh_edge. A null operation means no reliable operation site was captured, for example with imported STEP, cached geometry, or unsupported operations. The publication location, when available, is the part's show() site. Use read_source with start_line to inspect either location.",
        ),
        spec::<TracePartSource>(
            "trace_part_source",
            "Use when the user asks where a selected face, edge, or part comes from. Pass its instance_id and current revision from the message or get_selection. Returns a Python show() file and line when known, or the path of a linked STL or STEP asset. Use read_source with start_line around the publication line, then find_symbol for the builder. This traces the containing part. Individual face and edge creation history is unavailable.",
        ),
        spec::<SetParameter>(
            "set_parameter",
            "Stage and build a published numeric parameter. Keep the last committed model and values on failure.",
        ),
        spec::<crate::motion::DefineMechanism>(
            "define_mechanism",
            "Save and build a complete mechanism definition as an undoable design revision. Optional draft_id combines staged source changes and joint definitions atomically. Fixed, prismatic, revolute and arc-length path joints use explicit local frames in metres, normalized xyzw quaternions and unit axes. Moving joints require limits and initial coordinates in m or rad. Paths use metre line/arc segments with continuous tangents and a nonparallel up direction; closed tracks distribute transport roll to close their orientation seam. Path coordinates are arc length in metres. Base joints form a spanning tree. Optional residual constraints solve declared passive joints for coordinate ratios, point coincidence, distance, aligned axes and closing hinge frames. Initial coordinates select the assembly branch. Limits, singularities, infeasible targets and uncertifiable motion reject the request; optional collision blocking requires conservative BRep-verified proxies for every instance. Compound box/sphere pieces preserve openings; bounds proxies can fill them.",
        ),
        spec::<crate::motion::GetMotion>(
            "get_motion",
            "Get authoritative revision/pose version, joint coordinates (m/rad) and instance poses (mm, xyzw). Manipulation does not rebuild geometry. Collision metadata states whether swept blocking is enabled, its approximate proxy accuracy, clearance and ignored pairs.",
        ),
        requirement_spec::<crate::requirements::tool::ProjectArgs>(
            "list_requirements",
            "List the project's requirements: each one's id, status, print (the checks in plain English), diagnostics, last result and active run, plus the catalog fingerprint that save_requirement_draft needs. Read-only; runs nothing. Requirements imported with Save/Open show their stored results as history until run again.",
            "",
        ),
        requirement_spec::<crate::requirements::tool::ProjectArgs>(
            "get_requirement_library",
            "The requirement library: rules, primitives, defaults, print templates, the vague-word table and the IR JSON schema as ir_schema.",
            "",
        ),
        requirement_spec::<crate::requirements::tool::ProjectArgs>(
            "get_requirement_schema",
            "The requirement IR JSON schema alone (ir_schema) and the requirement tool names. Use it when the client hides compile_requirement's input schema.",
            "",
        ),
        requirement_spec::<crate::requirements::tool::CompileArgs>(
            "compile_requirement",
            "Fully compile one requirement IR against the current builds and return its diagnostics, print and planned check count. Saves nothing and runs nothing.",
            REQUIREMENTS_DRAFTING,
        ),
        requirement_spec::<crate::requirements::tool::SaveArgs>(
            "save_requirement_draft",
            "Compile one requirement IR and store it as a DRAFT for the user to review and approve. Needs expected_catalog from list_requirements. Runs nothing.",
            REQUIREMENTS_DRAFTING,
        ),
        requirement_spec::<crate::requirements::draft::DraftArgs>(
            "draft_requirement",
            "Create or edit a requirement draft in one call. Use the host-provided context_id when available to preserve the original text and edit target. Otherwise provide the exact user text and the existing id for an edit. Supply relationships with exact quotations and claim-specific face letters. Use slide_clearance, seat, and thread_engagement for placed-fit intent, or supply a library rule. Keeps unverified intent visible. Compiles, applies deterministic IR corrections and saves for review even when a placement or clarification is pending. The compiler routes the checks. Returns only this draft's review text and diagnostics. Do not retry an identical draft while a placement search is pending.",
            "",
        ),
        requirement_spec::<crate::requirements::tool::RunArgs>(
            "run_requirement",
            "Run one approved requirement and wait for its result.",
            REQUIREMENTS_RUNNING,
        ),
        requirement_spec::<crate::requirements::tool::RunArgs>(
            "start_requirement_run",
            "Start running one approved requirement and return at once with the run; follow it with list_requirements. One run per project at a time.",
            REQUIREMENTS_RUNNING,
        ),
        requirement_spec::<crate::requirements::tool::CancelArgs>(
            "cancel_requirement_run",
            "Cancel an active requirement run; the previous result is kept.",
            "",
        ),
        spec::<crate::requirements::route::ChecksBetweenArgs>(
            "list_checks_between_models",
            "What the requirement engine can check between parts of the given models (model files and code models, as in the requirement's chips): every rule and measure primitive of the library, each with whether a claim of it between parts of these models is checkable, how (one_model, spans_models: the check relates the parts itself, each read in its own model; placed_together: on the meshes once the models are placed together), and otherwise the compiler's reason and whether an assembly would make it checkable. Read-only, computed by the same routing the compiler uses. Call it before writing a claim that names more than one model, pick the rule whose summary says what the user meant, and never tell the user something cannot be checked without it.",
        ),
        spec::<crate::requirements::placed::commands::ListPlacementsArgs>(
            "list_placements",
            "List the project's placed STL instances: instance id (inst_...), model file, status (ok, needs_review or dormant, with the reason), who chose it, what it is mated to and the motion it leaves free with ranges. Read-only. Requirements about two STL files refer to these ids; a reference to a file with exactly one instance needs no id.",
        ),
        spec::<crate::requirements::placed::commands::SuggestPlacementsArgs>(
            "suggest_placements",
            "Compute candidate placements of one model file (STL, or STEP through its tessellation) on another model file or on a placed instance (ids and file paths only). Narrow them to what the user said: intent end_to_end for \"their ends together / end to end / in a line\" (a flat end of each against the other, side faces flush, in line); faces [{model, face}] for faces the user named or selected (use resolved face ids from inspect_placement_selection, describe_model_faces or find_model_face, with at most one moving face and several fixed faces allowed to bound a slot). Never invent face names. Returns candidates with stable candidate_id, mates, free motion with ranges, evidence, geometric distinguishing facts, penetration, contact area and whether each is valid over its whole free range; equivalent placements are collapsed. Saves nothing. Choosing between several valid candidates is the user's decision: show them the candidates and their distinguishing facts and let them choose in the app; never pick one yourself.",
        ),
        spec::<crate::requirements::placed::commands::SuggestPlacementsArgs>(
            "start_placement_search",
            "Start a cancellable background placement search. Takes the same moving_model, fixed, intent, faces and optional replace as suggest_placements. Copy resolved face ids unchanged; several faces on the fixed side can bound a slot. Returns a search_id immediately. Use get_placement_search for its stage and candidates. Saves nothing.",
        ),
        spec::<crate::requirements::placed::commands::PlacementSearchArgs>(
            "get_placement_search",
            "Read a placement search by workspace and search_id. Returns its current phase and state. A completed search includes candidates, validity and auto_place just like suggest_placements. The latest search for a project is retained.",
        ),
        spec::<crate::requirements::placed::commands::PlacementSearchArgs>(
            "cancel_placement_search",
            "Request cancellation of a background placement search by workspace and search_id. It may report cancelling until the geometry worker stops. No placements are changed.",
        ),
        spec::<crate::requirements::placed::assembly_pose::InspectAssemblyPoseArgs>(
            "inspect_assembly_pose",
            "Check several relationships at the same stored reference pose in one connected assembly. Get instance ids from list_placements and fitted face ids from inspect_placement_selection or describe_model_faces. Combine no_overlap, clearance and between_planes in one request. For between_planes, select the moving collar face to measure just that face, or omit it to measure the whole moving mesh. The check uses infinite planes and does not check the walls’ finite footprints. thread_evidence reports fitted threads on a directly mated pair; engagement remains inconclusive. Use a placement search to propose poses. Full slide and thread travel are outside this static check.",
        ),
        spec::<crate::requirements::placed::commands::PlaceModelArgs>(
            "place_model",
            "Place a model by candidate_id with the same intent, faces and optional replace as the completed search, only when it reports exactly one valid candidate (auto_place); the candidates are recomputed and a candidate that is not the single valid one is refused. With several valid candidates the user chooses in the app. Saves the placement, recompiles the requirements that refer to the model and returns their diagnostics and print lines.",
        ),
        spec::<crate::requirements::placed::faces::DescribeModelFacesArgs>(
            "describe_model_faces",
            "List the faces the placement engine fitted on one model file (STL, or STEP through its tessellation): face id (plane_3, cylinder_0), kind, plain description, area, centre, normal or axis, radius, shaft/bore, and role (end: an end of the part, what end_to_end places against; outer: a flat face on the outside), largest first, with the part's long axis and bounds, in the file's own mm coordinates. Read-only. Use it to turn the user's words (\"the top face\", \"its end\", \"the hole\") into face ids for suggest_placements faces and requirement placement_faces; a requirement keeps the face by identity, not by id, so the id only has to be right now; when the words fit several faces, ask the user to select the face in the viewer instead of guessing.",
        ),
        spec::<crate::requirements::placed::faces::FindModelFaceArgs>(
            "find_model_face",
            "Turn a face the user selected in the viewer (an entity from get_selection, in a model file's tab) into the engine's face id on that model file, matched by geometry. Returns the face (id, description, role) and whether it fit exactly or is only the nearest; alternatives mean ambiguity: ask the user. Read-only. For several picks in the same model tab use inspect_placement_selection. Pass exact, unambiguous ids as placement faces.",
        ),
        spec::<crate::requirements::placed::faces::InspectPlacementSelectionArgs>(
            "inspect_placement_selection",
            "Resolve one to sixteen selected faces from the same model tab and revision. Pass the original get_selection entities and optional model entry and builder. Use the returned placement_face references unchanged: only exact, unambiguous matches have one. For a nearest, ambiguous, or failed match, ask the user to pick the face again. Parallel plane pairs report facing and separation in mm. Both inward-facing walls of a fixed slot can go into the same placement request. Skip lookup when a chip already has a resolved face id.",
        ),
        spec::<crate::requirements::placed::commands::RemovePlacementArgs>(
            "remove_placement",
            "Remove one placed instance by id. Refused while another placement is mated to it or a requirement refers to it. Recompiles the requirements that referred to the model.",
        ),
        spec::<crate::motion::CheckInterference>(
            "check_interference",
            "Check 1..64 named instance pairs at an explicit revision and settled pose version. Exact BRep distances/intersection volumes are enabled by default. Optional conservative proxy results identify their clearance expansion and explicitly ignored pairs. Motion during the query invalidates the result; proxy contact is not proof of CAD interference.",
        ),
        spec::<Export>(
            "export",
            "Export the committed model to STEP or STL at the authoritative motion pose; return an opaque artifact handle. Moving mechanisms require the current pose_version from get_motion. STL uses binary float32 millimetre coordinates and private fresh tessellation with absolute linear deflection setting 0.025 mm and angular setting 0.1 rad. Nonzero facets that collapse/reverse under float32 or triangulation vertices rounded by more than 0.025 mm reject the export without publication; use STEP or explicitly reposition the design. Degenerate kernel seams are removed and normals match exported vertices. These are meshing settings, not a certified universal surface-error bound; exact CAD geometry is unchanged. STEP retains exact CAD surfaces.",
        ),
        spec::<crate::project_files::ExportStl>(
            "export_stl",
            "Save 1 to 64 binary STL files from the current committed model directly into its saved project folder (macOS). Supply outputs with .stl paths relative to the project root or to the optional project-relative directory, and optional instance_id values from get_project. Omit instance_id for the entire posed assembly. Individual parts export in part-local coordinates, without the published position or mechanism pose. For mechanisms pass the current pose_version from get_motion. Destination directories must exist; use create_directory if needed. Existing files are preserved. Geometry is generated before saving, and filesystem failures are reported per file. Use export for a downloadable artifact.",
        ),
        spec::<Undo>(
            "undo",
            "Build a previous successful input state as a new revision, preserving history and current geometry on failure.",
        ),
        spec::<crate::mesh_ops::TransformMesh>(
            "transform_mesh",
            "Apply a rigid transform (translate mm, rotate axis+angle_deg, per-axis scale, mirror_axis) to a managed STL mesh asset, then rebuild as a new revision. Use for simple dimensional tweaks on STL assets — inspect get_project's assets map for the asset key. Only .stl assets qualify; CadQuery/BRep parts must be edited through source or set_parameter. Returns a build job; poll get_job.",
        ),
        spec::<CheckPrintability>(
            "check_printability",
            "Run heuristic printability checks on the current revision: watertight/manifold edges, degenerate triangles, build-volume fit, minimum feature size and overhang fraction for a process preset (fdm default, resin, sla, generic). Works on STL mesh projects and CadQuery projects (tessellated through export). Results are estimates for triage — not a slicer. Requires the current revision; pass pose_version for a posed mechanism.",
        ),
    ];
    for tool in &mut tools {
        tool.output_schema = match tool.name.as_str() {
            "set_annotation" | "delete_annotation" | "build" | "repair_display" | "get_job"
            | "cancel_job" | "set_parameter" | "define_mechanism" | "undo" | "transform_mesh" => {
                Some(result_schema::<crate::Job>())
            }
            "get_motion" => Some(result_schema::<crate::motion::Snapshot>()),
            "draft_requirement" => Some(result_schema::<crate::requirements::draft::DraftReport>()),
            name if crate::requirements::tool::TOOL_NAMES.contains(&name) => {
                Some(result_schema::<crate::requirements::tool::Reply>())
            }
            "list_checks_between_models" => {
                Some(result_schema::<crate::requirements::route::ChecksReply>())
            }
            "list_placements" => Some(result_schema::<
                crate::requirements::placed::commands::ListPlacementsReply,
            >()),
            "describe_model_faces" => Some(result_schema::<
                crate::requirements::placed::faces::ModelFacesReply,
            >()),
            "find_model_face" => {
                Some(result_schema::<crate::requirements::placed::faces::FoundFace>())
            }
            "suggest_placements" => Some(result_schema::<
                crate::requirements::placed::candidates::SuggestOutcome,
            >()),
            "start_placement_search" | "get_placement_search" | "cancel_placement_search" => {
                Some(result_schema::<
                    crate::requirements::placed::commands::PlacementSearchStatus,
                >())
            }
            "inspect_placement_selection" => Some(result_schema::<
                crate::requirements::placed::faces::PlacementSelection,
            >()),
            "inspect_assembly_pose" => Some(result_schema::<
                crate::requirements::placed::assembly_pose::AssemblyPoseReply,
            >()),
            "place_model" => Some(result_schema::<
                crate::requirements::placed::commands::PlaceReply,
            >()),
            "remove_placement" => Some(result_schema::<
                crate::requirements::placed::commands::RemoveReply,
            >()),
            "read_source" => Some(result_schema::<SourceReply>()),
            "find_symbol" => Some(result_schema::<SymbolReply>()),
            "search_source" => Some(result_schema::<SourceMatches>()),
            "update_source" => Some(result_schema::<SourceUpdate>()),
            "move_file" => Some(result_schema::<crate::project_files::MoveFile>()),
            "create_directory" => Some(result_schema::<crate::project_files::CreateDirectory>()),
            "set_dimensions" => Some(result_schema::<crate::views::DimensionsReply>()),
            "redraw_canvas" => Some(result_schema::<crate::views::RedrawReply>()),
            "view_attachments" => Some(result_schema::<crate::attachments::AttachmentsReply>()),
            "get_selection" => Some(result_schema::<crate::geometry::SelectionReply>()),
            "trace_mesh_edges" => Some(result_schema::<crate::stl_model::EdgeTraceReply>()),
            "trace_cad_edge" => Some(result_schema::<CadEdgeTraceReply>()),
            "match_mesh_edge" => Some(result_schema::<MeshEdgeMatchResult>()),
            "trace_part_source" => Some(result_schema::<PartSourceTrace>()),
            "inspect" => Some(result_schema::<crate::geometry::InspectionReply>()),
            "check_printability" => {
                Some(result_schema::<crate::printability::PrintabilityReport>())
            }
            "check_interference" => Some(result_schema::<crate::geometry::InterferenceReply>()),
            "capture_views" => Some(result_schema::<crate::views::CaptureToolReply>()),
            "compare_views" => Some(result_schema::<crate::views::ViewsReply>()),
            "export" => Some(result_schema::<crate::artifacts::ExportReply>()),
            "export_stl" => Some(result_schema::<crate::project_files::ExportStlReply>()),
            "get_project" => Some(result_schema::<crate::project_result::Reply>()),
            _ => None,
        };
        tool.mcp_output_schema = match tool.name.as_str() {
            "capture_views" => Some(result_schema::<crate::views::CaptureToolMetadata>()),
            "compare_views" => Some(result_schema::<crate::views::ViewsMetadata>()),
            "view_attachments" => Some(result_schema::<crate::attachments::AttachmentsMetadata>()),
            "export" => Some(result_schema::<crate::artifacts::McpExportReply>()),
            _ => None,
        };
    }
    tools
}
pub fn definitions_ref() -> &'static [ToolSpec] {
    static DEFINITIONS: std::sync::OnceLock<Vec<ToolSpec>> = std::sync::OnceLock::new();
    DEFINITIONS.get_or_init(build_definitions)
}
pub fn definitions() -> Vec<ToolSpec> {
    definitions_ref().to_vec()
}
/// Input-only projection for providers that do not accept result schemas. Do
/// not clone/count unused output metadata against their model context budget.
pub fn input_definitions() -> Vec<ToolSpec> {
    definitions_ref()
        .iter()
        .map(|tool| ToolSpec {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: tool.input_schema.clone(),
            output_schema: None,
            mcp_output_schema: None,
        })
        .collect()
}
pub fn definition(name: &str) -> Option<&'static ToolSpec> {
    definitions_ref().iter().find(|tool| tool.name == name)
}
/// Legacy names remain callable for clients with a cached tool catalog.
pub fn canonical_name(name: &str) -> &str {
    match name {
        "read_source_lines" => "read_source",
        "capture_view" => "capture_views",
        _ => name,
    }
}
fn parse<T: for<'de> Deserialize<'de>>(arguments: Value) -> Result<T> {
    serde_json::from_value(arguments)
        .map_err(|error| Error::domain("INVALID_REQUEST", error.to_string()))
}
fn source_limit(value: Option<usize>, default: usize, max: usize, field: &str) -> Result<usize> {
    let value = value.unwrap_or(default);
    if !(1..=max).contains(&value) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("{field} must be between 1 and {max}"),
        ));
    }
    Ok(value)
}

fn source_page(
    file: SourceContent,
    start: usize,
    limit: usize,
    offset: usize,
) -> Result<SourceLines> {
    const MAX_BYTES: usize = 8192;
    let mut lines = file
        .source
        .split_inclusive('\n')
        .enumerate()
        .skip(start - 1)
        .peekable();
    if offset != 0
        && !lines
            .peek()
            .is_some_and(|(_, line)| offset < line.len() && line.is_char_boundary(offset))
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "byte_offset must point to a UTF-8 character on the first line",
        ));
    }
    let mut page = SourceLines {
        path: file.path,
        hash: file.hash,
        source: String::new(),
        start_line: start,
        byte_offset: offset,
        next_line: None,
        next_byte_offset: 0,
    };
    for (index, line) in lines.by_ref().take(limit) {
        let skip = if index + 1 == start { offset } else { 0 };
        let remaining = &line[skip..];
        let count = remaining.floor_char_boundary(MAX_BYTES - page.source.len());
        page.source.push_str(&remaining[..count]);
        if count < remaining.len() {
            page.next_line = Some(index + 1);
            page.next_byte_offset = skip + count;
            return Ok(page);
        }
    }
    page.next_line = lines.next().map(|(index, _)| index + 1);
    Ok(page)
}

impl Core {
    pub async fn dispatch(
        &self,
        context: &ToolContext,
        name: &str,
        arguments: Value,
    ) -> Result<Value> {
        if name.len() > 80 || context.actor.len() > 256 || name.chars().any(char::is_control) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Invalid tool or actor identifier",
            ));
        }
        let workspace = arguments["workspace_id"].as_str().unwrap_or("").to_string();
        let activity = crate::events::ToolActivity::start(
            self.activity.clone(),
            workspace,
            &context.actor,
            name,
        );
        let result = self.dispatch_inner(context, name, arguments).await;
        activity.finish(result.is_ok());
        result
    }
    async fn dispatch_inner(
        &self,
        context: &ToolContext,
        name: &str,
        arguments: Value,
    ) -> Result<Value> {
        if context.actor.is_empty() {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Transport actor identity is required",
            ));
        }
        self.ensure_actor_active(&context.actor)?;
        match name {
            "get_project" => {
                let args: GetProject = parse(arguments)?;
                match args.workspace_id {
                    Some(workspace) => {
                        let mut project = self.get_project(&workspace).await?;
                        if let Some(parts) = project["model"]["parts"].as_array_mut() {
                            for part in parts {
                                if let Some(part) = part.as_object_mut() {
                                    part.remove("mesh");
                                }
                            }
                        }
                        if let Some(activity) = project["activity"].as_array_mut() {
                            if activity.len() > 20 {
                                activity.drain(..activity.len() - 20);
                            }
                            for job in activity {
                                if let Some(diagnostics) = job.get_mut("diagnostics") {
                                    *diagnostics = json!({"code":diagnostics["code"],"message":diagnostics["message"]});
                                }
                            }
                        }
                        let mut project: crate::project_result::Project =
                            serde_json::from_value(project)?;
                        if let Some(sections) = args.sections {
                            let has = |section: ProjectSection| sections.contains(&section);
                            if !has(ProjectSection::Model) {
                                project.model = None;
                            }
                            if !has(ProjectSection::Parameters) {
                                project.parameters = None;
                            }
                            if !has(ProjectSection::Annotations) {
                                project.annotations = None;
                            }
                            if !has(ProjectSection::Mechanism) {
                                project.mechanism = None;
                            }
                            if !has(ProjectSection::Motion) {
                                project.motion = None;
                            }
                            if !has(ProjectSection::Activity) {
                                project.activity = None;
                            }
                            if !has(ProjectSection::Recordings) {
                                project.recordings = None;
                            }
                            if !has(ProjectSection::Assets) {
                                project.assets = None;
                                project.dependencies = None;
                            }
                        }
                        Ok(json!(project))
                    }
                    None => Ok(json!(crate::project_result::WorkspaceListing {
                        workspace_ids: self.list_visible_workspaces().await,
                        protocol_version: PROTOCOL_VERSION,
                        tools: definitions_ref().iter().map(|s| s.name.clone()).collect(),
                    })),
                }
            }
            "get_selection" => {
                let args: GetSelection = parse(arguments)?;
                let mut reply = self.get_selection(&args.workspace_id).await?;
                if args.history_names == Some(true) {
                    let refs = reply["entities"].clone();
                    if refs.as_array().is_none_or(Vec::is_empty) {
                        reply["history_names"] = json!({
                            "status": "unavailable", "reason": "no_selection", "entities": []
                        });
                        return Ok(reply);
                    }
                    let inspection = self
                        .query_as_actor(
                            &context.actor,
                            &args.workspace_id,
                            reply["revision"].as_str().unwrap_or_default(),
                            "inspect",
                            json!({"entities": refs, "history_names": true}),
                        )
                        .await?;
                    let entities = inspection["entities"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|item| {
                            json!({
                                "reference": item["reference"],
                                "status": item["history_references_status"].as_str().unwrap_or("unavailable"),
                                "geometry_reference": item["anchor"]["entity"],
                                "reason": item["history_references_reason"],
                                "references": item["history_references"].as_array().cloned().unwrap_or_default(),
                            })
                        })
                        .collect::<Vec<_>>();
                    reply["history_names"] = json!({
                        "status": inspection["history_names"]["status"],
                        "reason": inspection["history_names"]["reason"],
                        "entities": entities,
                    });
                }
                Ok(reply)
            }
            "capture_view" => {
                let args: crate::views::Capture = parse(arguments)?;
                self.capture_view(&context.actor, args).await
            }
            "capture_views" => self.capture_views(&context.actor, parse(arguments)?).await,
            "compare_views" => self.compare_views(&context.actor, parse(arguments)?).await,
            "set_dimensions" => {
                let args: crate::views::SetDimensions = parse(arguments)?;
                self.set_dimensions(&context.actor, args).await
            }
            "view_attachments" => {
                let args: crate::attachments::ViewAttachments = parse(arguments)?;
                Ok(serde_json::to_value(self.view_attachments(args)?)?)
            }
            "redraw_canvas" => {
                let args: crate::views::RedrawCanvas = parse(arguments)?;
                self.redraw_canvas(&context.actor, args).await
            }
            "find_symbol" => {
                let args: FindSymbol = parse(arguments)?;
                let limit = source_limit(args.max_matches, 20, 50, "max_matches")?;
                if args.symbol.is_empty() || args.symbol.len() > 256 {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "symbol must be 1–256 UTF-8 bytes",
                    ));
                }
                let files = self
                    .source_files_at(&args.workspace_id, &args.version)
                    .await?;
                if let Some(path) = &args.path {
                    crate::validate_path(path)?;
                    if !files.contains_key(path) {
                        return Err(Error::domain("INVALID_REQUEST", "Unknown source file"));
                    }
                }
                let skip = if let Some(cursor) = &args.cursor {
                    if !files.contains_key(&cursor.path)
                        || args.path.as_ref().is_some_and(|path| path != &cursor.path)
                    {
                        return Err(Error::domain(
                            "INVALID_REQUEST",
                            "Unknown symbol cursor path",
                        ));
                    }
                    cursor.skip
                } else {
                    0
                };
                let mut sources = BTreeMap::new();
                let mut bytes = 0;
                let mut next_batch = None;
                for (path, source) in &files {
                    if args.path.as_ref().is_some_and(|filter| filter != path)
                        || args
                            .cursor
                            .as_ref()
                            .is_some_and(|cursor| path < &cursor.path)
                    {
                        continue;
                    }
                    // Keep the request below 64 MiB even with worst-case JSON escaping.
                    if !sources.is_empty() && bytes + source.len() + path.len() > 8 * 1024 * 1024 {
                        next_batch = Some(SymbolCursor {
                            path: path.clone(),
                            skip: 0,
                        });
                        break;
                    }
                    bytes += source.len() + path.len();
                    sources.insert(path, source);
                }
                let data = self.entry_analysis_with_cancel(
                    "find_symbol",
                    json!({"sources": sources, "symbol": args.symbol, "kind": args.kind, "limit": limit, "skip": skip}),
                    self.actor_signal(&context.actor),
                ).await?;
                let mut result: SymbolReply = serde_json::from_value(data)?;
                result.next_cursor = result.next_cursor.or(next_batch);
                Ok(json!(result))
            }
            "search_source" => {
                let args: SearchSource = parse(arguments)?;
                let start = source_limit(args.start_line, 1, usize::MAX, "start_line")?;
                let limit = source_limit(args.max_matches, 20, 50, "max_matches")?;
                if args.query.is_empty()
                    || args.query.len() > 256
                    || args.query.contains(['\r', '\n'])
                {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "query must be 1–256 UTF-8 bytes on one line",
                    ));
                }
                let files = self
                    .source_files_at(&args.workspace_id, &args.version)
                    .await?;
                for path in args.path.iter().chain(args.cursor.iter().map(|c| &c.path)) {
                    crate::validate_path(path)?;
                    if !files.contains_key(path) {
                        return Err(Error::domain("INVALID_REQUEST", "Unknown source file"));
                    }
                }
                if args.cursor.as_ref().is_some_and(|c| {
                    c.line == 0
                        || args.start_line.is_some()
                        || args.path.as_ref().is_some_and(|p| p != &c.path)
                }) {
                    return Err(Error::domain("INVALID_REQUEST", "Invalid search cursor"));
                }
                let mut matches = Vec::new();
                let mut next_cursor = None;
                'files: for (path, source) in &files {
                    if args.path.as_ref().is_some_and(|p| p != path)
                        || args.cursor.as_ref().is_some_and(|c| path < &c.path)
                    {
                        continue;
                    }
                    let first = args
                        .cursor
                        .as_ref()
                        .filter(|c| &c.path == path)
                        .map_or(start, |c| c.line);
                    for (index, text) in source.lines().enumerate().skip(first - 1) {
                        let Some(byte_offset) = text.find(&args.query) else {
                            continue;
                        };
                        let line = index + 1;
                        if matches.len() == limit {
                            next_cursor = Some(SearchCursor {
                                path: path.clone(),
                                line,
                            });
                            break 'files;
                        }
                        let begin = text.ceil_char_boundary(byte_offset.saturating_sub(96));
                        let end = text.floor_char_boundary((begin + 384).min(text.len()));
                        matches.push(SourceMatch {
                            path: path.clone(),
                            line,
                            byte_offset,
                            preview: text[begin..end].into(),
                            entities: Vec::new(),
                        });
                    }
                }
                if !matches.is_empty() {
                    let _memory = self.pin_workspace(&args.workspace_id).await?;
                    let workspaces = self.workspace_metadata(&args.workspace_id).await?;
                    let stored = &workspaces[&args.workspace_id].stored;
                    if stored.current == args.version {
                        let current = stored.revisions.load(&args.version).await?;
                        let mut locations: BTreeMap<_, _> = matches
                            .iter_mut()
                            .map(|hit| ((hit.path.as_str(), hit.line as u64), &mut hit.entities))
                            .collect();
                        for part in current.model["parts"].as_array().into_iter().flatten() {
                            let (Some(id), Some(file), Some(line)) = (
                                part["instance_id"].as_str(),
                                part["source"]["file"].as_str(),
                                part["source"]["line"].as_u64(),
                            ) else {
                                continue;
                            };
                            if id == "model"
                                && crate::project_entry::model_entry_asset(&current.inputs)
                                    .is_some()
                            {
                                continue;
                            }
                            if let Some(entities) = locations.get_mut(&(file, line)) {
                                entities.push(Entity {
                                    revision: args.version.clone(),
                                    instance_id: id.into(),
                                    entity_id: "part:0".into(),
                                });
                            }
                        }
                    }
                }
                Ok(json!(SourceMatches {
                    hash: args.path.as_ref().map(|p| crate::hash(&files[p])),
                    next_line: args.path.as_ref().and(next_cursor.as_ref().map(|c| c.line)),
                    path: args.path,
                    matches,
                    next_cursor,
                }))
            }
            "read_source" | "read_source_lines" => {
                let args: ReadSource = parse(arguments)?;
                if name == "read_source"
                    && !args.paged.unwrap_or(false)
                    && args.start_line.is_none()
                    && args.max_lines.is_none()
                    && args.byte_offset.is_none()
                {
                    return Ok(json!(SourceReply::Full(
                        self.source_content(&args.workspace_id, &args.version, &args.path)
                            .await?
                    )));
                }
                let start = source_limit(args.start_line, 1, usize::MAX, "start_line")?;
                let limit = source_limit(args.max_lines, 80, 200, "max_lines")?;
                let file = self
                    .source_content(&args.workspace_id, &args.version, &args.path)
                    .await?;
                Ok(json!(SourceReply::Page(source_page(
                    file,
                    start,
                    limit,
                    args.byte_offset.unwrap_or(0)
                )?)))
            }
            "set_annotation" => {
                let args: SetAnnotation = parse(arguments)?;
                let id = args.annotation.id.clone();
                Ok(json!(
                    self.edit_annotation(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        &id,
                        Some(args.annotation),
                        &context.actor
                    )
                    .await?
                ))
            }
            "delete_annotation" => {
                let args: DeleteAnnotation = parse(arguments)?;
                Ok(json!(
                    self.edit_annotation(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        &args.annotation_id,
                        None,
                        &context.actor
                    )
                    .await?
                ))
            }
            "update_source" => {
                let args: UpdateSource = parse(arguments)?;
                let draft = self
                    .update_source(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        args.draft_id.as_deref(),
                        args.changes,
                        &context.actor,
                    )
                    .await?;
                let changed_files = draft
                    .inputs
                    .files
                    .iter()
                    .filter(|(path, source)| {
                        draft.source_hashes.get(*path) != Some(&crate::hash(source))
                    })
                    .map(|(path, source)| ChangedSource {
                        path: path.clone(),
                        bytes: source.len(),
                        hash: crate::hash(source),
                    })
                    .collect();
                Ok(json!(SourceUpdate {
                    id: draft.id,
                    base_revision: draft.base_revision,
                    changed_files,
                    source_hashes: draft.source_hashes,
                    actor: draft.actor,
                }))
            }
            "move_file" => Ok(json!(
                self.move_project_file(parse(arguments)?, &context.actor)
                    .await?
            )),
            "create_directory" => Ok(json!(
                self.create_project_directory(parse(arguments)?, &context.actor)
                    .await?
            )),
            "build" => {
                let args: Build = parse(arguments)?;
                let wait_ms = args.wait_ms.unwrap_or(DEFAULT_JOB_WAIT_MS);
                if wait_ms > MAX_JOB_WAIT_MS {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "wait_ms must be between 0 and 30000",
                    ));
                }
                let mut job = self
                    .build(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        &args.draft_id,
                        &context.actor,
                    )
                    .await?;
                if wait_ms > 0 {
                    job = self
                        .wait_job(
                            &args.workspace_id,
                            &job.id,
                            std::time::Duration::from_millis(wait_ms),
                            &context.actor,
                        )
                        .await?;
                }
                project_job_diagnostics(&mut job, args.include_logs);
                Ok(json!(job))
            }
            "transform_mesh" => {
                let args: crate::mesh_ops::TransformMesh = parse(arguments)?;
                Ok(json!(self.transform_mesh(&context.actor, args).await?))
            }
            "check_printability" => {
                let args: CheckPrintability = parse(arguments)?;
                Ok(json!(
                    self.check_printability(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        args.pose_version,
                        args.process
                    )
                    .await?
                ))
            }
            "repair_display" => {
                let args: crate::recovery::RepairDisplay = parse(arguments)?;
                Ok(json!(self.repair_display(&context.actor, args).await?))
            }
            "get_job" => {
                let args: GetJob = parse(arguments)?;
                let wait_ms = args.wait_ms.unwrap_or(DEFAULT_JOB_WAIT_MS);
                if wait_ms > MAX_JOB_WAIT_MS {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "wait_ms must be between 0 and 30000",
                    ));
                }
                let mut job = if wait_ms > 0 {
                    self.wait_job(
                        &args.workspace_id,
                        &args.job_id,
                        std::time::Duration::from_millis(wait_ms),
                        &context.actor,
                    )
                    .await?
                } else {
                    self.get_job(&args.workspace_id, &args.job_id).await?
                };
                project_job_diagnostics(&mut job, args.include_logs);
                Ok(json!(job))
            }
            "cancel_job" => {
                let args: Job = parse(arguments)?;
                Ok(json!(
                    self.cancel_job(&args.workspace_id, &args.job_id).await?
                ))
            }
            "inspect" => {
                let args: Inspect = parse(arguments)?;
                let mut payload = serde_json::to_value(&args)?;
                payload.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                let result = self
                    .query_as_actor(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        "inspect",
                        payload,
                    )
                    .await?;
                let reply: crate::geometry::InspectionReply = serde_json::from_value(result)?;
                Ok(json!(reply))
            }
            "trace_mesh_edges" => {
                let args: TraceMeshEdges = parse(arguments)?;
                self.query_as_actor(
                    &context.actor,
                    &args.workspace_id,
                    &args.revision,
                    "trace_mesh_edges",
                    json!({"entities": args.entities}),
                )
                .await
            }
            "trace_cad_edge" => {
                let args: TraceCadEdge = parse(arguments)?;
                let reply: CadEdgeTraceReply = serde_json::from_value(
                    self.query_as_actor(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        "trace_cad_edge",
                        json!({"entities": args.entities, "pose_version": args.pose_version}),
                    )
                    .await?,
                )?;
                Ok(json!(reply))
            }
            "match_mesh_edge" => {
                let args: MatchMeshEdge = parse(arguments)?;
                let tolerance = args.tolerance_mm.unwrap_or(0.15);
                if !(1e-6..=5.).contains(&tolerance) {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "tolerance_mm must be between 0.000001 and 5 mm",
                    ));
                }
                let segments = self
                    .query_as_actor(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        "mesh_edge_segments",
                        json!({"entities": args.entities}),
                    )
                    .await?;
                let reply: MeshEdgeMatchResult = serde_json::from_value(
                    self.query_as_actor(
                        &context.actor,
                        &args.target_workspace_id,
                        &args.target_revision,
                        "match_mesh_edge",
                        json!({"segments": segments, "instance_id": args.target_instance_id,
                           "pose_version": args.target_pose_version, "tolerance_mm": tolerance}),
                    )
                    .await?,
                )?;
                Ok(json!(reply))
            }
            "trace_part_source" => {
                let args: TracePartSource = parse(arguments)?;
                let _memory = self.pin_workspace(&args.workspace_id).await?;
                let workspaces = self.workspace(&args.workspace_id).await?;
                let current = workspaces[&args.workspace_id].stored.current_revision();
                if current.id != args.revision {
                    return Err(Error::domain(
                        "STALE_ENTITY",
                        "Source trace requires the current revision",
                    ));
                }
                let part = current.model["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|part| part["instance_id"] == args.instance_id)
                    .ok_or_else(|| Error::domain("STALE_ENTITY", "Unknown part instance"))?;
                let source: Option<crate::geometry::SourceLocation> =
                    serde_json::from_value(part["source"].clone())?;
                let linked_entry = (args.instance_id == "model")
                    .then(|| crate::project_entry::model_entry_asset(&current.inputs))
                    .flatten()
                    .map(|(entry, _, _)| entry);
                let (publication, asset_path) = match (linked_entry, source) {
                    (Some(entry), _) => (None, Some(entry)),
                    (None, Some(location)) if current.inputs.files.contains_key(&location.file) => {
                        (Some(location), None)
                    }
                    (None, Some(location))
                        if crate::portable::model_file_format(&location.file).is_some() =>
                    {
                        (None, Some(location.file))
                    }
                    _ => (None, None),
                };
                Ok(json!(PartSourceTrace {
                    revision: args.revision,
                    instance_id: args.instance_id,
                    publication,
                    asset_path
                }))
            }
            "set_parameter" => {
                let args: SetParameter = parse(arguments)?;
                Ok(json!(
                    self.set_parameter(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        &args.parameter_id,
                        args.value,
                        &args.unit,
                        &context.actor
                    )
                    .await?
                ))
            }
            "define_mechanism" => {
                let args: crate::motion::DefineMechanism = parse(arguments)?;
                Ok(json!(self.define_mechanism(&context.actor, args).await?))
            }
            "get_motion" => {
                let args: crate::motion::GetMotion = parse(arguments)?;
                Ok(json!(
                    self.get_motion(&args.workspace_id, &args.revision).await?
                ))
            }
            // No approve tool exists here: approval is user-only
            // (`Core::approve_requirement`, a desktop command).
            "draft_requirement" => {
                let draft: crate::requirements::draft::DraftArgs = parse(arguments)?;
                Ok(json!(self.draft_requirement(&context.actor, draft).await?))
            }
            name if crate::requirements::tool::TOOL_NAMES.contains(&name) => {
                let args = crate::requirements::tool::control_for(name, arguments)
                    .expect("a requirement tool")?;
                Ok(json!(
                    self.control_requirements(&context.actor, args).await?
                ))
            }
            "list_checks_between_models" => {
                let args: crate::requirements::route::ChecksBetweenArgs = parse(arguments)?;
                Ok(json!(
                    crate::requirements::route::checks_between(&args.models)
                        .map_err(|e| Error::domain("INVALID_REQUEST", e))?
                ))
            }
            "list_placements" => {
                let args: crate::requirements::placed::commands::ListPlacementsArgs =
                    parse(arguments)?;
                Ok(json!(self.list_placements(&args.workspace_id).await?))
            }
            "suggest_placements" => {
                let args: crate::requirements::placed::commands::SuggestPlacementsArgs =
                    parse(arguments)?;
                let ask = args.ask();
                Ok(json!(
                    self.search_placements(
                        &context.actor,
                        &args.workspace_id,
                        args.moving_model,
                        args.fixed,
                        ask,
                        args.replace,
                        |_| {},
                    )
                    .await?
                ))
            }
            "start_placement_search" => Ok(json!(
                self.start_placement_search(&context.actor, parse(arguments)?)
                    .await?
            )),
            "get_placement_search" | "cancel_placement_search" => Ok(json!(
                self.placement_search_status(
                    &context.actor,
                    parse(arguments)?,
                    name == "cancel_placement_search"
                )
                .await?
            )),
            "inspect_placement_selection" => Ok(json!(
                self.inspect_placement_selection(&context.actor, parse(arguments)?)
                    .await?
            )),
            "inspect_assembly_pose" => Ok(json!(
                self.inspect_assembly_pose(&context.actor, parse(arguments)?)
                    .await?
            )),
            // The agent may only place what the engine itself would: the one
            // valid candidate. The user chooses among several in the app.
            "place_model" => {
                let args: crate::requirements::placed::commands::PlaceModelArgs = parse(arguments)?;
                Ok(json!(
                    self.place_model_replacing(
                        &context.actor,
                        &args.workspace_id,
                        args.candidate_id.clone(),
                        args.moving_model.clone(),
                        args.fixed.clone(),
                        args.ask(),
                        crate::placements::ChosenBy::Engine,
                        args.replace.clone(),
                    )
                    .await?
                ))
            }
            "describe_model_faces" => {
                let args: crate::requirements::placed::faces::DescribeModelFacesArgs =
                    parse(arguments)?;
                Ok(json!(
                    self.describe_model_faces(&context.actor, &args.workspace_id, args.model)
                        .await?
                ))
            }
            "find_model_face" => {
                let args: crate::requirements::placed::faces::FindModelFaceArgs = parse(arguments)?;
                Ok(json!(self.find_model_face(&context.actor, args).await?))
            }
            "remove_placement" => {
                let args: crate::requirements::placed::commands::RemovePlacementArgs =
                    parse(arguments)?;
                Ok(json!(
                    self.remove_placement(&context.actor, &args.workspace_id, args.instance)
                        .await?
                ))
            }
            "check_interference" => {
                let args: crate::motion::CheckInterference = parse(arguments)?;
                self.check_interference(&context.actor, args).await
            }
            "export" => {
                let args: Export = parse(arguments)?;
                let mut payload = serde_json::to_value(&args)?;
                payload.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                let result = self
                    .query_as_actor(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        "export",
                        payload,
                    )
                    .await?;
                let reply: crate::artifacts::ExportReply = serde_json::from_value(result)?;
                Ok(json!(reply))
            }
            "export_stl" => Ok(json!(
                self.export_stl_files(parse(arguments)?, &context.actor)
                    .await?
            )),
            "undo" => {
                let args: Undo = parse(arguments)?;
                Ok(json!(
                    self.undo(
                        &args.workspace_id,
                        &args.expected_current_revision,
                        &context.actor
                    )
                    .await?
                ))
            }
            _ => Err(Error::domain(
                "UNSUPPORTED_OPERATION",
                format!("Unknown tool: {name}"),
            )),
        }
    }
}

fn project_job_diagnostics(job: &mut crate::Job, include_logs: Option<bool>) {
    let Some(diagnostics) = job.diagnostics.as_object_mut() else {
        return;
    };
    if job.state == crate::JobState::Succeeded {
        if diagnostics.get("auto_edit").is_some_and(Value::is_null) {
            diagnostics.remove("auto_edit");
        }
        if diagnostics.get("logs_truncated") == Some(&Value::Bool(false)) {
            diagnostics.remove("logs_truncated");
        }
        let show_logs = include_logs.unwrap_or(false);
        if !show_logs {
            let removed = diagnostics.remove("logs");
            match removed.as_ref().and_then(Value::as_str) {
                Some(text) if !text.is_empty() => {
                    diagnostics.insert("logs_omitted".into(), Value::Bool(true));
                    diagnostics.insert("logs_bytes".into(), json!(text.len()));
                }
                _ => {
                    diagnostics.remove("logs_truncated");
                }
            }
        } else if diagnostics.get("logs").and_then(Value::as_str) == Some("") {
            diagnostics.remove("logs");
            diagnostics.remove("logs_truncated");
        }
        if diagnostics.is_empty() {
            job.diagnostics = Value::Null;
        }
    } else if include_logs == Some(false)
        && let Some(details) = diagnostics
            .get_mut("details")
            .and_then(Value::as_object_mut)
    {
        let removed = details.remove("logs");
        match removed.as_ref().and_then(Value::as_str) {
            Some(text) if !text.is_empty() => {
                details.insert("logs_omitted".into(), Value::Bool(true));
                details.insert("logs_bytes".into(), json!(text.len()));
            }
            _ => {
                details.remove("logs_truncated");
            }
        }
    }
}
