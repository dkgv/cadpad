//! Selection and viewport requests are workspace/revision scoped. Rendering stays
//! in the frontend; a missing or mismatched viewport is an explicit tool error.
use crate::{Core, Error, Result, tools::Entity};
use base64::Engine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub position: [f64; 3],
    pub quaternion: [f64; 4],
    pub target: [f64; 3],
    pub zoom: f64,
    pub orthographic: bool,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Iso,
    Front,
    Rear,
    Top,
    Bottom,
    Left,
    Right,
}
/// A part-local box to frame, such as the `change` bounds a mesh edit returns.
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct FrameBounds {
    pub instance_id: String,
    pub min: [f64; 3],
    pub max: [f64; 3],
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub workspace_id: String,
    pub revision: String,
    /// Highlight these revision-scoped parts, faces or edges in the image.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub entities: Vec<Entity>,
    /// Frame the capture around the selected entities instead of the whole model.
    #[serde(default)]
    pub frame_entities: bool,
    /// Frame the capture around a part-local box instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_bounds: Option<FrameBounds>,
    pub pose_version: Option<u64>,
    pub camera_preset: Option<Preset>,
    pub camera: Option<Camera>,
    pub dimensions: Option<bool>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum ImageMime {
    #[serde(rename = "image/png")]
    Png,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CaptureImage {
    pub mime_type: ImageMime,
    pub data: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CapturePart {
    pub instance_id: String,
    pub bounds: crate::geometry::Bounds,
    pub volume: Option<f64>,
    pub coordinate_space: crate::geometry::CoordinateSpace,
    /// Published features on this part; list them with `list_feature_faces`.
    #[serde(default)]
    pub feature_count: usize,
}
/// MCP keeps the PNG in a content block; all numeric metadata stays structured.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CaptureMetadata {
    #[serde(flatten)]
    pub context: crate::geometry::ExactContext,
    pub camera: Camera,
    pub poses: std::collections::BTreeMap<String, crate::kinematics::Pose>,
    pub joint_states: Vec<crate::kinematics::JointState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlighted_entities: Vec<Entity>,
    pub visible_part_ids: Vec<String>,
    #[schemars(range(min = 1, max = 1600))]
    pub width: u32,
    #[schemars(range(min = 1, max = 1200))]
    pub height: u32,
    /// Numeric context tolerance in millimetres; rendered pixels are not
    /// authoritative measurements.
    #[schemars(range(min = 0.0))]
    pub tolerance_mm: f64,
    #[schemars(length(max = 128))]
    pub numeric_context: Vec<CapturePart>,
}
/// Native dispatch always includes the image, including for the built-in agent.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CaptureReply {
    #[serde(flatten)]
    pub metadata: CaptureMetadata,
    pub image: CaptureImage,
}
/// Capture before editing; compare_views reuses these exact cameras after editing.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureViews {
    pub workspace_id: String,
    pub revision: String,
    /// Highlight these revision-scoped parts, faces or edges in the image.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub entities: Vec<Entity>,
    /// Frame all baseline views around the selected entities. compare_views reuses these cameras.
    #[serde(default)]
    pub frame_entities: bool,
    /// Frame the views around a part-local box, such as a mesh edit's change
    /// bounds. compare_views reuses these cameras.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_bounds: Option<FrameBounds>,
    pub pose_version: Option<u64>,
    /// Standalone single capture without saving a baseline.
    pub single: Option<bool>,
    /// Preset camera for a standalone capture.
    pub camera_preset: Option<Preset>,
    /// Explicit camera for a standalone capture.
    pub camera: Option<Camera>,
    /// Defaults to iso, front, right, top. One to four distinct views.
    pub views: Option<Vec<Preset>>,
    pub dimensions: Option<bool>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareViews {
    pub workspace_id: String,
    pub revision: String,
    pub pose_version: Option<u64>,
    pub capture_id: String,
    /// Re-send the baseline "before" PNGs alongside "after" PNGs. Defaults to false since baseline images were already returned by capture_views.
    #[serde(default)]
    pub include_baseline: Option<bool>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ComparedView {
    pub view: Preset,
    pub before: Option<CaptureMetadata>,
    pub after: CaptureMetadata,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ViewsMetadata {
    pub workspace_id: String,
    pub capture_id: String,
    pub compared_to: Option<String>,
    /// Images follow this order: after for captures; before then after per view for comparisons.
    pub views: Vec<ComparedView>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct LabeledImage {
    pub label: String,
    #[serde(flatten)]
    pub image: CaptureImage,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ViewsReply {
    #[serde(flatten)]
    pub metadata: ViewsMetadata,
    pub images: Vec<LabeledImage>,
}
#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
pub(crate) enum CaptureToolReply {
    Single(CaptureReply),
    Baseline(ViewsReply),
}

#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
pub(crate) enum CaptureToolMetadata {
    Single(CaptureMetadata),
    Baseline(ViewsMetadata),
}

struct SavedViews {
    id: String,
    actor: String,
    workspace: String,
    dimensions: bool,
    views: Vec<(Preset, CaptureReply)>,
}
// Bounded across the app: at most eight sets, each at most 4 MiB encoded PNGs.
const MAX_CAPTURE_SET_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DimensionScope {
    Selected,
    Pinned,
    All,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct SetDimensions {
    pub workspace_id: String,
    pub visible: bool,
    pub scope: DimensionScope,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DimensionsReply {
    pub workspace_id: String,
    pub revision: String,
    pub visible: bool,
    pub scope: DimensionScope,
}
/// One named thing to point at.
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    /// The words your reply uses for it, such as `foot`. At most 40 characters.
    #[schemars(length(min = 1, max = 40))]
    pub label: String,
    /// Exact faces or edges, or `part:0` for a whole part.
    #[schemars(length(min = 1, max = 32))]
    pub entities: Vec<Entity>,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct PointOut {
    pub workspace_id: String,
    pub revision: String,
    /// Replaces the marks on screen. An empty list removes them.
    #[schemars(length(max = 6))]
    pub marks: Vec<Mark>,
    /// Turn the view first, such as `bottom` for an underside. Omit to keep the user's angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<Preset>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PointedMark {
    pub label: String,
    /// Link target for this name in the reply.
    pub link: String,
    /// False when every part it is on is hidden in the canvas.
    pub shown: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PointOutReply {
    pub workspace_id: String,
    pub revision: String,
    pub marks: Vec<PointedMark>,
}
/// What the viewport answers: the labels it could not show.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PointOutAcknowledgment {
    workspace_id: String,
    revision: String,
    missing: Vec<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RedrawCanvas {
    pub workspace_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RedrawReply {
    pub workspace_id: String,
    pub revision: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenModel {
    pub workspace_id: String,
    /// Project-relative path, such as `parts/knob.stl` or `parts/knob.cadpad`.
    pub entry: String,
    /// Builder id. Omit for an STL or STEP file (`$file`) or a .cadpad file (`$native`). Legacy Python models are not supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenModelReply {
    pub workspace_id: String,
    pub entry: String,
    pub builder: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ExportDialogFormat {
    STEP,
    STL,
    #[serde(rename = "3MF")]
    ThreeMf,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportItem {
    /// Project-relative model path from `get_project` with `sections: ["catalog"]`.
    pub entry: String,
    /// Builder ID from `get_project` with `sections: ["catalog"]`. Defaults to `$native` for `.cadpad` and `$file` for STL/STEP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<String>,
    /// Optional subset of published part `instance_id`s to select. Omit to export the whole model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub parts: Option<Vec<String>>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenExportDialog {
    /// Project workspace ID (or a model-view workspace ID belonging to that project).
    pub workspace_id: String,
    /// One to 64 models (and optional part subsets) to select in the Export dialog.
    #[schemars(length(min = 1, max = 64))]
    pub items: Vec<ExportItem>,
    /// Optional export format to pre-select (`STEP`, `STL`, or `3MF`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportDialogFormat>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenExportDialogItem {
    pub entry: String,
    pub builder: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenExportDialogReply {
    pub workspace_id: String,
    pub format: ExportDialogFormat,
    pub items: Vec<OpenExportDialogItem>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct ViewRequest {
    pub id: String,
    pub workspace_id: String,
    pub revision: String,
    pub command: String,
    pub arguments: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewReply {
    pub data: Option<Value>,
    pub error: Option<Value>,
}
struct Pending {
    token: String,
    sender: oneshot::Sender<ViewReply>,
}
#[derive(Default)]
struct ViewState {
    sender: Option<(String, mpsc::Sender<ViewRequest>)>,
    pending: HashMap<String, Pending>,
    selections: HashMap<String, Vec<Entity>>,
    captures: VecDeque<Arc<SavedViews>>,
}
#[derive(Clone, Default)]
pub struct ViewService {
    state: Arc<Mutex<ViewState>>,
}
struct PendingGuard {
    id: String,
    state: Arc<Mutex<ViewState>>,
}
impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.state.lock().unwrap().pending.remove(&self.id);
    }
}
impl ViewService {
    pub fn attach(&self) -> (String, mpsc::Receiver<ViewRequest>) {
        let token = uuid::Uuid::new_v4().to_string();
        let (sender, receiver) = mpsc::channel(8);
        let mut state = self.state.lock().unwrap();
        state.pending.clear();
        state.sender = Some((token.clone(), sender));
        (token, receiver)
    }
    pub fn complete(&self, token: &str, id: &str, reply: ViewReply) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state
            .pending
            .get(id)
            .is_none_or(|pending| pending.token != token)
        {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Viewport response belongs to an expired request or window",
            ));
        }
        let pending = state.pending.remove(id).unwrap();
        let _ = pending.sender.send(reply);
        Ok(())
    }
    pub async fn request(
        &self,
        workspace: &str,
        revision: &str,
        command: &str,
        arguments: Value,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        let receive = {
            let mut state = self.state.lock().unwrap();
            let (token, sender) = state.sender.clone().ok_or_else(|| {
                Error::domain(
                    "APP_UNAVAILABLE",
                    "No CAD viewport is connected; open the workspace in Cadpad",
                )
            })?;
            let (send, receive) = oneshot::channel();
            state.pending.insert(
                id.clone(),
                Pending {
                    token,
                    sender: send,
                },
            );
            if sender
                .try_send(ViewRequest {
                    id: id.clone(),
                    workspace_id: workspace.into(),
                    revision: revision.into(),
                    command: command.into(),
                    arguments,
                })
                .is_err()
            {
                state.pending.remove(&id);
                return Err(Error::domain(
                    "APP_UNAVAILABLE",
                    "Viewport is unavailable or busy; retry after opening the workspace",
                ));
            }
            receive
        };
        let _guard = PendingGuard {
            id,
            state: self.state.clone(),
        };
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Viewport request cancelled"));
        }
        let reply = tokio::select! {
            reply=tokio::time::timeout(Duration::from_secs(10),receive)=>reply.map_err(|_|Error::domain("APP_UNAVAILABLE","Viewport did not respond within 10 seconds"))?.map_err(|_|Error::domain("APP_UNAVAILABLE","Viewport disconnected"))?,
            _=cancel.changed()=>return Err(Error::domain("CANCELLED","Viewport request cancelled")),
        };
        if let Some(error) = reply.error {
            return Err(Error::Domain {
                code: error["code"].as_str().unwrap_or("APP_UNAVAILABLE").into(),
                message: error["message"]
                    .as_str()
                    .unwrap_or("Viewport operation failed")
                    .into(),
                details: Value::Null,
            });
        }
        reply
            .data
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Empty viewport response"))
    }
}
fn validate_frame_bounds(frame_entities: bool, bounds: Option<&FrameBounds>) -> Result<()> {
    let Some(bounds) = bounds else {
        return Ok(());
    };
    if frame_entities {
        return Err(Error::domain(
            "INVALID_PARAMETER",
            "Frame either the entities or the bounds",
        ));
    }
    if bounds.min.iter().chain(&bounds.max).any(|v| !v.is_finite())
        || (0..3).any(|axis| bounds.min[axis] > bounds.max[axis])
    {
        return Err(Error::domain(
            "INVALID_PARAMETER",
            "frame_bounds needs finite min ≤ max on every axis",
        ));
    }
    Ok(())
}

fn validate_camera(camera: &Camera) -> Result<()> {
    let finite = camera
        .position
        .iter()
        .chain(camera.quaternion.iter())
        .chain(camera.target.iter())
        .all(|value| value.is_finite());
    if !finite
        || !camera.zoom.is_finite()
        || camera.zoom <= 0.0
        || (camera.quaternion.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() > 1e-6
    {
        return Err(Error::domain(
            "INVALID_PARAMETER",
            "Camera requires finite coordinates, positive zoom and a normalized xyzw quaternion",
        ));
    }
    Ok(())
}
fn committed_capture_bounds(project: &Value) -> Value {
    let parts = project["model"]["parts"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .take(128)
                .map(|part| {
                    json!({
                        "instance_id": part["instance_id"],
                        "bounds": part["bounds"],
                        "volume": part["volume"],
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "committed_revision": project["revision"],
        "parts": parts,
        "note": "The viewport did not draw this revision. These bounds are the committed model, not a screenshot.",
    })
}
fn validate_view_entities(project: &Value, revision: &str, entities: &[Entity]) -> Result<()> {
    if entities.len() > 64 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Select at most 64 entities",
        ));
    }
    for entity in entities {
        let part = project["model"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["instance_id"] == entity.instance_id)
            .ok_or_else(|| Error::domain("STALE_ENTITY", "Unknown selected instance"))?;
        let (kind, index) = entity
            .entity_id
            .split_once(':')
            .ok_or_else(|| Error::domain("STALE_ENTITY", "Invalid selected entity"))?;
        let index = index
            .parse::<u64>()
            .map_err(|_| Error::domain("STALE_ENTITY", "Invalid selected topology index"))?;
        let valid = match kind {
            "part" => index == 0,
            "face" => index < part["face_count"].as_u64().unwrap_or(0),
            "edge" => index < part["edge_count"].as_u64().unwrap_or(0),
            _ => false,
        };
        if entity.revision != revision || !valid {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Selection does not belong to this revision",
            ));
        }
    }
    Ok(())
}
fn validate_marks(marks: &[Mark]) -> Result<()> {
    let invalid = |message: &str| Err(Error::domain("INVALID_PARAMETER", message));
    if marks.len() > 6 {
        return invalid("Point out at most 6 things at once");
    }
    for (index, mark) in marks.iter().enumerate() {
        let length = mark.label.chars().count();
        if mark.label.trim().is_empty() || length > 40 || mark.label.chars().any(char::is_control) {
            return invalid("Each label needs 1 to 40 characters on one line");
        }
        if marks[..index].iter().any(|other| other.label == mark.label) {
            return invalid("Give each mark its own label");
        }
        if mark.entities.is_empty() || mark.entities.len() > 32 {
            return invalid("Each mark needs 1 to 32 entities");
        }
    }
    Ok(())
}
/// `cadpad:show/<revision>/<n>/<instance>=face:1,face:2&<instance>=part:0`. The
/// link carries the geometry itself, so it still works after a restart. The
/// desktop chat reads it in `callouts.ts`.
fn mark_link(revision: &str, number: usize, entities: &[Entity]) -> String {
    let encode = |text: &str| {
        text.bytes()
            .map(|byte| match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    char::from(byte).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect::<String>()
    };
    let mut parts: Vec<(&str, Vec<&str>)> = Vec::new();
    for entity in entities {
        match parts.iter_mut().find(|(id, _)| *id == entity.instance_id) {
            Some((_, ids)) => ids.push(&entity.entity_id),
            None => parts.push((&entity.instance_id, vec![&entity.entity_id])),
        }
    }
    let parts = parts
        .iter()
        .map(|(id, entities)| format!("{}={}", encode(id), entities.join(",")))
        .collect::<Vec<_>>()
        .join("&");
    format!("cadpad:show/{}/{number}/{parts}", encode(revision))
}
impl Core {
    pub fn attach_view(&self) -> (String, mpsc::Receiver<ViewRequest>) {
        self.views.attach()
    }
    pub fn complete_view(&self, token: &str, id: &str, reply: ViewReply) -> Result<()> {
        self.views.complete(token, id, reply)
    }
    pub async fn set_selection(
        &self,
        workspace: &str,
        revision: &str,
        entities: Vec<Entity>,
    ) -> Result<()> {
        let project = self.get_project(workspace).await?;
        if project["revision"] != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Selection revision is no longer committed",
            ));
        }
        validate_view_entities(&project, revision, &entities)?;
        self.views
            .state
            .lock()
            .unwrap()
            .selections
            .insert(workspace.into(), entities);
        Ok(())
    }
    pub async fn get_selection(&self, workspace: &str) -> Result<Value> {
        let project = self.get_project(workspace).await?;
        let entities = self
            .views
            .state
            .lock()
            .unwrap()
            .selections
            .get(workspace)
            .cloned()
            .unwrap_or_default();
        let stale = entities
            .iter()
            .any(|entity| project["revision"] != entity.revision);
        let entities = if stale { vec![] } else { entities };
        let parts = project["model"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|part| {
                entities
                    .iter()
                    .any(|entity| part["instance_id"] == entity.instance_id)
            })
            .map(|part| {
                serde_json::from_value::<crate::geometry::SelectedPart>(json!({
                    "instance_id":part["instance_id"],"source":part["source"],"bounds":part["bounds"],
                    "volume":part["volume"],"feature_count":part["features"].as_object().map_or(0, |features| features.len()),"units":"mm"
                }))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(json!(crate::geometry::SelectionReply {
            workspace_id: workspace.into(),
            revision: project["revision"].as_str().unwrap().into(),
            entities,
            history_names: None,
            parts,
            expired: stale,
            pose_version: project["motion"]["pose_version"].as_u64().unwrap(),
            joint_states: serde_json::from_value(project["motion"]["joints"].clone())?,
            units: crate::geometry::Units::Millimetres,
        }))
    }
    pub async fn capture_view(&self, actor: &str, mut args: Capture) -> Result<Value> {
        self.ensure_actor_active(actor)?;
        let width = args.width.unwrap_or(1024);
        let height = args.height.unwrap_or(768);
        if width == 0 || height == 0 || width > 1600 || height > 1200 {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Capture dimensions must be between 1×1 and 1600×1200",
            ));
        }
        if args.camera.is_some() && args.camera_preset.is_some() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Choose an explicit camera or a preset",
            ));
        }
        if let Some(camera) = &args.camera {
            validate_camera(camera)?;
        }
        if args.frame_entities && args.entities.is_empty() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Select one or more entities to frame",
            ));
        }
        validate_frame_bounds(args.frame_entities, args.frame_bounds.as_ref())?;
        let project = self.get_project(&args.workspace_id).await?;
        if project["revision"] != args.revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Capture revision is no longer committed",
            ));
        }
        validate_view_entities(&project, &args.revision, &args.entities)?;
        let motion = self.get_motion(&args.workspace_id, &args.revision).await?;
        if args.pose_version.unwrap_or(0) != motion.pose_version {
            return Err(Error::domain(
                "POSE_CONFLICT",
                "Capture requires the current pose_version from get_motion",
            ));
        }
        args.pose_version = Some(motion.pose_version);
        args.width = Some(width);
        args.height = Some(height);
        let mut arguments = serde_json::to_value(&args)?;
        arguments["motion"] = json!(motion);
        let data = match self
            .views
            .request(
                &args.workspace_id,
                &args.revision,
                "capture",
                arguments,
                self.actor_signal(actor),
            )
            .await
        {
            Ok(data) => data,
            Err(error) if error.code() == "APP_UNAVAILABLE" => {
                return Err(error.with_details(committed_capture_bounds(&project)));
            }
            Err(error) => return Err(error),
        };
        if !args.entities.is_empty() && data["highlighted_entities"] != json!(args.entities) {
            return Err(Error::domain(
                "VIEW_NOT_READY",
                "Viewport did not confirm the requested highlights",
            ));
        }
        let camera: Camera = serde_json::from_value(data["camera"].clone())
            .map_err(|_| Error::domain("INVALID_REQUEST", "Viewport returned an invalid camera"))?;
        validate_camera(&camera)?;
        let encoded = data["image"].as_str().ok_or_else(|| {
            Error::domain("INVALID_REQUEST", "Viewport did not return a PNG image")
        })?;
        if encoded.len() > 6 * 1024 * 1024 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Viewport image exceeds the capture limit",
            ));
        }
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::domain("INVALID_REQUEST", "Invalid capture encoding"))?;
        if png.len() < 24
            || png[..8] != [137, 80, 78, 71, 13, 10, 26, 10]
            || &png[12..16] != b"IHDR"
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Capture is not a PNG image",
            ));
        }
        let actual_width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let actual_height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        if actual_width == 0 || actual_height == 0 || actual_width > width || actual_height > height
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Viewport image dimensions exceed the requested bounds",
            ));
        }
        if data["revision"] != args.revision
            || data["pose_version"] != motion.pose_version
            || self
                .get_motion(&args.workspace_id, &args.revision)
                .await?
                .pose_version
                != motion.pose_version
        {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Capture belongs to an obsolete revision or pose",
            ));
        }
        let visible = data["visible_part_ids"].as_array().ok_or_else(|| {
            Error::domain("INVALID_REQUEST", "Viewport did not report visible parts")
        })?;
        let all_parts = project["model"]["parts"].as_array().unwrap();
        if visible.len() > all_parts.len()
            || visible
                .iter()
                .any(|id| !all_parts.iter().any(|part| part["instance_id"] == *id))
        {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Viewport returned unknown part IDs",
            ));
        }
        let numeric_context = all_parts
            .iter()
            .filter(|part| visible.contains(&part["instance_id"]))
            .take(128)
            .map(|part| {
                serde_json::from_value::<CapturePart>(json!({
                    "instance_id":part["instance_id"],"bounds":part["bounds"],
                    "volume":part["volume"],"coordinate_space":"part_local",
                    "feature_count":part["features"].as_object().map_or(0, |features| features.len())
                }))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(json!(CaptureReply {
            metadata: CaptureMetadata {
                context: crate::geometry::ExactContext {
                    revision: args.revision,
                    pose_version: motion.pose_version,
                    units: crate::geometry::Units::Millimetres,
                    accuracy: crate::geometry::Accuracy::Exact,
                },
                camera,
                poses: motion.evaluation.poses,
                joint_states: motion.evaluation.joints,
                highlighted_entities: args.entities,
                visible_part_ids: serde_json::from_value(json!(visible))?,
                width: actual_width,
                height: actual_height,
                tolerance_mm: 1.0e-6,
                numeric_context,
            },
            image: CaptureImage {
                mime_type: ImageMime::Png,
                data: encoded.into()
            },
        }))
    }
    pub async fn capture_views(&self, actor: &str, args: CaptureViews) -> Result<Value> {
        self.ensure_actor_active(actor)?;
        if args.single.unwrap_or(false) {
            if args.views.is_some() {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    "Use camera_preset or camera for a standalone capture",
                ));
            }
            return self
                .capture_view(
                    actor,
                    Capture {
                        workspace_id: args.workspace_id,
                        revision: args.revision,
                        pose_version: args.pose_version,
                        entities: args.entities,
                        frame_entities: args.frame_entities,
                        frame_bounds: args.frame_bounds,
                        camera_preset: args.camera_preset,
                        camera: args.camera,
                        dimensions: args.dimensions,
                        width: args.width,
                        height: args.height,
                    },
                )
                .await;
        }
        if args.camera.is_some() || args.camera_preset.is_some() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Set single=true to supply a standalone camera",
            ));
        }
        if args.frame_entities && args.entities.is_empty() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Select one or more entities to frame",
            ));
        }
        validate_frame_bounds(args.frame_entities, args.frame_bounds.as_ref())?;
        let views = args
            .views
            .unwrap_or_else(|| vec![Preset::Iso, Preset::Front, Preset::Right, Preset::Top]);
        if views.is_empty()
            || views.len() > 4
            || views
                .iter()
                .enumerate()
                .any(|(i, v)| views[..i].contains(v))
        {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Choose one to four distinct views",
            ));
        }
        let dimensions = args.dimensions.unwrap_or(false);
        let mut captured = Vec::new();
        let mut bytes = 0;
        for view in views {
            let reply: CaptureReply = serde_json::from_value(
                self.capture_view(
                    actor,
                    Capture {
                        workspace_id: args.workspace_id.clone(),
                        revision: args.revision.clone(),
                        pose_version: args.pose_version,
                        entities: args.entities.clone(),
                        frame_entities: args.frame_entities,
                        frame_bounds: args.frame_bounds.clone(),
                        camera_preset: Some(view.clone()),
                        camera: None,
                        dimensions: Some(dimensions),
                        width: Some(args.width.unwrap_or(640)),
                        height: Some(args.height.unwrap_or(480)),
                    },
                )
                .await?,
            )?;
            bytes += reply.image.data.len();
            if bytes > MAX_CAPTURE_SET_BYTES {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    "Capture set exceeds 4 MiB; request smaller images",
                ));
            }
            captured.push((view, reply));
        }
        self.finish_capture(
            actor,
            &args.workspace_id,
            &args.revision,
            args.pose_version,
            dimensions,
            captured,
            None,
            false,
        )
        .await
    }
    pub async fn compare_views(&self, actor: &str, args: CompareViews) -> Result<Value> {
        self.ensure_actor_active(actor)?;
        let baseline = self.views.state.lock().unwrap().captures.iter()
            .find(|saved| saved.id == args.capture_id && saved.actor == actor && saved.workspace == args.workspace_id)
            .cloned().ok_or_else(|| Error::domain("INVALID_REQUEST", "Capture expired or does not belong to this session and workspace; capture_views before editing"))?;
        let mut captured = Vec::new();
        let mut bytes = 0;
        for (view, before) in &baseline.views {
            let reply: CaptureReply = serde_json::from_value(
                self.capture_view(
                    actor,
                    Capture {
                        workspace_id: args.workspace_id.clone(),
                        revision: args.revision.clone(),
                        pose_version: args.pose_version,
                        camera_preset: None,
                        entities: if before.metadata.context.revision == args.revision {
                            before.metadata.highlighted_entities.clone()
                        } else {
                            Vec::new()
                        },
                        frame_entities: false,
                        frame_bounds: None,
                        camera: Some(before.metadata.camera.clone()),
                        dimensions: Some(baseline.dimensions),
                        width: Some(before.metadata.width),
                        height: Some(before.metadata.height),
                    },
                )
                .await?,
            )?;
            if reply.metadata.width != before.metadata.width
                || reply.metadata.height != before.metadata.height
            {
                return Err(Error::domain(
                    "VIEW_NOT_READY",
                    "Viewport size changed; restore its previous size before comparing",
                ));
            }
            bytes += reply.image.data.len();
            if bytes > MAX_CAPTURE_SET_BYTES {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    "Comparison exceeds 4 MiB; capture a smaller baseline",
                ));
            }
            captured.push((view.clone(), reply));
        }
        self.finish_capture(
            actor,
            &args.workspace_id,
            &args.revision,
            args.pose_version,
            baseline.dimensions,
            captured,
            Some(baseline),
            args.include_baseline.unwrap_or(false),
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    async fn finish_capture(
        &self,
        actor: &str,
        workspace: &str,
        revision: &str,
        pose_version: Option<u64>,
        dimensions: bool,
        captured: Vec<(Preset, CaptureReply)>,
        baseline: Option<Arc<SavedViews>>,
        include_baseline_images: bool,
    ) -> Result<Value> {
        // Reject the whole set if the model moved or changed between individual captures.
        self.ensure_actor_active(actor)?;
        if self.get_motion(workspace, revision).await?.pose_version != pose_version.unwrap_or(0) {
            return Err(Error::domain(
                "POSE_CONFLICT",
                "Model moved during capture; retry with the current pose_version",
            ));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut images = Vec::new();
        let mut views = Vec::new();
        for (index, (view, after)) in captured.iter().enumerate() {
            let before = baseline.as_ref().map(|saved| &saved.views[index].1);
            let label = serde_json::to_value(view)?.as_str().unwrap().to_owned();
            if include_baseline_images && let Some(before) = before {
                images.push(json!({"label":format!("{label} before"), "mime_type":"image/png", "data":before.image.data}));
            }
            images.push(json!({"label":format!("{label} after"), "mime_type":"image/png", "data":after.image.data}));
            views.push(
                json!({"view":view,"before":before.map(|b| &b.metadata),"after":after.metadata}),
            );
        }
        let result = json!({"workspace_id":workspace,"capture_id":id,"compared_to":baseline.as_ref().map(|b| &b.id),"views":views,"images":images});
        let mut state = self.views.state.lock().unwrap();
        while state.captures.len() >= 8 {
            state.captures.pop_front();
        }
        state.captures.push_back(Arc::new(SavedViews {
            id,
            actor: actor.into(),
            workspace: workspace.into(),
            dimensions,
            views: captured,
        }));
        Ok(result)
    }
    pub async fn set_dimensions(&self, actor: &str, args: SetDimensions) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let project = self.get_project(&args.workspace_id).await?;
        let revision = project["revision"].as_str().unwrap();
        let data = self
            .views
            .request(
                &args.workspace_id,
                revision,
                "dimensions",
                serde_json::to_value(&args)?,
                self.actor_signal(actor),
            )
            .await?;
        let reply: DimensionsReply = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid dimension acknowledgment",
            )
        })?;
        if reply.workspace_id != args.workspace_id || reply.revision != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Dimension acknowledgment belongs to another workspace or revision",
            ));
        }
        if reply.visible != args.visible || reply.scope != args.scope {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Viewport did not apply the requested dimension settings",
            ));
        }
        let workspaces = self.workspace(&args.workspace_id).await?;
        if workspaces
            .get(&args.workspace_id)
            .is_none_or(|ws| ws.stored.current != revision)
        {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Dimension acknowledgment belongs to an obsolete revision",
            ));
        }
        Ok(json!(reply))
    }
    /// Point at named geometry in the canvas, for the user to see what a reply
    /// means. Nothing is saved, and the user's selection is left alone.
    pub async fn point_out(&self, actor: &str, args: PointOut) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        validate_marks(&args.marks)?;
        let project = self.get_project(&args.workspace_id).await?;
        if project["revision"] != args.revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Point out geometry of the current revision; read it again with get_project",
            ));
        }
        for mark in &args.marks {
            validate_view_entities(&project, &args.revision, &mark.entities)?;
        }
        let data = self
            .views
            .request(
                &args.workspace_id,
                &args.revision,
                "point_out",
                serde_json::to_value(&args)?,
                self.actor_signal(actor),
            )
            .await?;
        let reply: PointOutAcknowledgment = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid point_out acknowledgment",
            )
        })?;
        if reply.workspace_id != args.workspace_id || reply.revision != args.revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "The marks were drawn on another workspace or revision",
            ));
        }
        let marks = args
            .marks
            .iter()
            .enumerate()
            .map(|(index, mark)| PointedMark {
                label: mark.label.clone(),
                link: mark_link(&args.revision, index + 1, &mark.entities),
                shown: !reply.missing.contains(&mark.label),
            })
            .collect();
        Ok(json!(PointOutReply {
            workspace_id: args.workspace_id,
            revision: args.revision,
            marks,
        }))
    }
    /// Re-present the displayed scene and ask the app to re-check the saved
    /// project folder, so a redraw also surfaces externally edited files.
    pub async fn redraw_canvas(&self, actor: &str, args: RedrawCanvas) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let project = self.get_project(&args.workspace_id).await?;
        let revision = project["revision"].as_str().unwrap().to_string();
        let data = self
            .views
            .request(
                &args.workspace_id,
                &revision,
                "redraw",
                serde_json::to_value(&args)?,
                self.actor_signal(actor),
            )
            .await?;
        let reply: RedrawReply = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid redraw acknowledgment",
            )
        })?;
        if reply.workspace_id != args.workspace_id || reply.revision != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Redraw acknowledgment belongs to another workspace or revision",
            ));
        }
        let workspaces = self.workspace(&args.workspace_id).await?;
        if workspaces
            .get(&args.workspace_id)
            .is_none_or(|ws| ws.stored.current != revision)
        {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Redraw acknowledgment belongs to an obsolete revision",
            ));
        }
        drop(workspaces);
        // The redraw re-checks the project folder; merge any builder change it
        // surfaced, after the redraw so the merge cannot invalidate it.
        self.schedule_project_reconcile(&args.workspace_id);
        Ok(json!(reply))
    }
    /// Switch the canvas to a project model. The file already on screen stays
    /// there until this runs; redraw_canvas does not open a different file.
    pub async fn open_model(&self, actor: &str, args: OpenModel) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        let builder = crate::tools::model_builder(&args.entry, args.builder.as_deref())?;
        // A model's own workspace names its project too: the canvas opens models by project.
        let root = self
            .model_parent(&args.workspace_id)
            .await
            .unwrap_or_else(|| args.workspace_id.clone());
        let project = self.get_project(&root).await?;
        let revision = project["revision"].as_str().unwrap_or("").to_string();
        let data = self
            .views
            .request(
                &root,
                &revision,
                "open_model",
                json!({"entry": args.entry, "builder": builder}),
                self.actor_signal(actor),
            )
            .await?;
        let mut reply: OpenModelReply = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid open acknowledgment",
            )
        })?;
        if reply.workspace_id != root || reply.entry != args.entry || reply.builder != builder {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Open acknowledgment belongs to another model",
            ));
        }
        reply.workspace_id = args.workspace_id;
        Ok(json!(reply))
    }
    /// Pre-populate and open the Export dialog for user preview and confirmation.
    /// Validates every requested model and part against the project catalog; writes no files.
    pub async fn open_export_dialog(&self, actor: &str, args: OpenExportDialog) -> Result<Value> {
        let _memory = self.pin_workspace(&args.workspace_id).await?;
        self.ensure_actor_active(actor)?;
        if args.items.is_empty() || args.items.len() > 64 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Select between 1 and 64 models for export",
            ));
        }
        let catalog = self.list_project_models(&args.workspace_id).await?;
        let project = self.get_project(&catalog.workspace_id).await?;
        let revision = project["revision"].as_str().unwrap_or("").to_string();

        let mut seen = std::collections::BTreeSet::new();
        let mut resolved_items = Vec::with_capacity(args.items.len());
        for item in args.items {
            let builder = crate::tools::model_builder(&item.entry, item.builder.as_deref())?;
            if !seen.insert((item.entry.clone(), builder.clone())) {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    format!("Duplicate export item `{}` ({builder})", item.entry),
                ));
            }
            let Some(model) = catalog
                .models
                .iter()
                .find(|model| model.entry == item.entry && model.builder == builder)
            else {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    format!(
                        "Unknown exportable model `{}` ({builder}). Call get_project with sections=[\"catalog\"] to see available models.",
                        item.entry
                    ),
                ));
            };
            let parts = if let Some(requested_parts) = item.parts {
                if requested_parts.is_empty() || requested_parts.len() > 128 {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        format!("Select between 1 and 128 parts for `{}`", item.entry),
                    ));
                }
                let mut seen_parts = std::collections::BTreeSet::new();
                let mut deduped = Vec::with_capacity(requested_parts.len());
                for part_id in requested_parts {
                    if part_id.trim().is_empty() {
                        return Err(Error::domain(
                            "INVALID_REQUEST",
                            format!("Part IDs for `{}` must not be empty", item.entry),
                        ));
                    }
                    if !model.parts.is_empty()
                        && !model.parts.iter().any(|part| part.instance_id == part_id)
                    {
                        let available: Vec<&str> = model
                            .parts
                            .iter()
                            .map(|part| part.instance_id.as_str())
                            .collect();
                        return Err(Error::domain(
                            "INVALID_REQUEST",
                            format!(
                                "Unknown part `{part_id}` in `{}`. Available parts: {}",
                                item.entry,
                                available.join(", ")
                            ),
                        ));
                    }
                    if seen_parts.insert(part_id.clone()) {
                        deduped.push(part_id);
                    }
                }
                deduped
            } else {
                Vec::new()
            };
            resolved_items.push(OpenExportDialogItem {
                entry: item.entry,
                builder,
                parts,
            });
        }

        let data = self
            .views
            .request(
                &catalog.workspace_id,
                &revision,
                "open_export_dialog",
                json!({
                    "items": resolved_items,
                    "format": args.format,
                }),
                self.actor_signal(actor),
            )
            .await?;
        let reply: OpenExportDialogReply = serde_json::from_value(data).map_err(|_| {
            Error::domain(
                "INVALID_REQUEST",
                "Viewport returned an invalid export dialog acknowledgment",
            )
        })?;
        if reply.workspace_id != catalog.workspace_id {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Export dialog acknowledgment belongs to another workspace",
            ));
        }
        Ok(json!(reply))
    }
}
