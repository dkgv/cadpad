//! Geometry the user selected in the viewport and attached to a prompt.
//!
//! A reference is a revision-scoped entity. Selection order assigns letters
//! (A, B, …) that match the viewport badges and the attached screenshot, so the
//! user can write "make A flush with B". Each reference resolves to exact
//! inspected properties plus the component source file whose `show()` call
//! published the part. Stale or unknown entities are request errors; they are
//! never relocated to a different face or edge.
use crate::runner::ToolExecutor;
use cadpad_core::{Error, Result, tools::Entity};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_REFERENCES: usize = 64;
pub const MAX_FOLDERS: usize = 8;
const MAX_FOLDER_ENTRIES: usize = 200;
const MAX_FOLDER_BYTES: usize = 32 * 1024;
/// Base64 PNG bytes; the runner resends the image every round under a 2 MiB context cap.
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_FILE_BYTES: usize = 48 * 1024;
const MAX_SOURCE_BYTES: usize = 96 * 1024;

/// One selected geometry reference, optionally scoped to a specific model workspace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachedReference {
    /// Model workspace that owns this entity; defaults to the turn's model workspace when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(flatten)]
    pub entity: Entity,
    /// Additional entities of the same kind as `entity` belonging to one fill selection: faces
    /// grown to their bounding edges (aggregated as one face) or tangent-connected edges
    /// (aggregated as one edge chain).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fill_entities: Vec<Entity>,
}

impl From<Entity> for AttachedReference {
    fn from(entity: Entity) -> Self {
        Self {
            workspace_id: None,
            entity,
            fill_entities: Vec::new(),
        }
    }
}

/// What the composer sends with a prompt.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Attachments {
    #[serde(default)]
    pub references: Vec<AttachedReference>,
    /// Base64 PNG: either the lettered viewport capture or a user-dropped reference image.
    #[serde(default)]
    pub image: Option<String>,
    /// Multiple base64 PNGs when geometry is referenced across several model canvases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Project-relative folders the user referenced from the Explorer.
    #[serde(default)]
    pub folders: Vec<String>,
    /// What the chat shows for this prompt when the app wrapped the user's words in instructions.
    #[serde(default)]
    pub display: Option<String>,
    /// Where a new chat was started from; ignored once the chat has messages.
    #[serde(default)]
    pub origin: crate::service::ChatOrigin,
    /// A requirement being edited from the Requirements composer.
    #[serde(default)]
    pub requirement_edit_id: Option<String>,
}

impl Attachments {
    /// All attached images in order (`images` when present, else `image`).
    pub fn all_images(&self) -> Vec<String> {
        if !self.images.is_empty() {
            self.images.clone()
        } else {
            self.image.clone().into_iter().collect()
        }
    }
}

/// The chip stored with a user chat message, so history shows what was referenced.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChatReference {
    pub letter: String,
    pub instance_id: String,
    pub entity_id: String,
    pub part: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Retain the owning model even after its workspace closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_entry: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Context resolved at turn start, ready for either backend.
#[derive(Clone, Debug, Default)]
pub struct Resolved {
    pub text: String,
    pub image: Option<String>,
    pub images: Vec<String>,
}

pub fn letter(index: usize) -> String {
    let mut text = String::new();
    let mut n = index as i64;
    loop {
        text.insert(0, (b'A' + (n % 26) as u8) as char);
        n = n / 26 - 1;
        if n < 0 {
            return text;
        }
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "face" => "Face",
        "edge" => "Edge",
        _ => "Whole part",
    }
}

/// Validates entities against one committed project and builds the chips.
pub fn summarize(project: &Value, entities: &[Entity]) -> Result<Vec<ChatReference>> {
    let mut projects = BTreeMap::new();
    projects.insert(String::new(), project.clone());
    let refs = entities
        .iter()
        .cloned()
        .map(AttachedReference::from)
        .collect::<Vec<_>>();
    summarize_multi(&projects, "", &refs)
}

/// Validates entities across one or more committed model workspaces and builds chips
/// with sequential letters (A, B, …) across all models.
pub fn summarize_multi(
    projects: &BTreeMap<String, Value>,
    default_workspace: &str,
    references: &[AttachedReference],
) -> Result<Vec<ChatReference>> {
    summarize_multi_from(projects, default_workspace, references, 0)
}

/// Like `summarize_multi`, starting letter labels at `letter_offset` (so a conversation
/// continues from the previous turn's last letter instead of restarting at A).
pub fn summarize_multi_from(
    projects: &BTreeMap<String, Value>,
    default_workspace: &str,
    references: &[AttachedReference],
    letter_offset: usize,
) -> Result<Vec<ChatReference>> {
    if references.len() > MAX_REFERENCES {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("Attach at most {MAX_REFERENCES} references"),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut chips = Vec::with_capacity(references.len());
    for (index, reference) in references.iter().enumerate() {
        let workspace = reference
            .workspace_id
            .as_deref()
            .unwrap_or(default_workspace);
        let project = projects
            .get(workspace)
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Unknown referenced workspace"))?;
        let revision = project["revision"].as_str().unwrap_or_default();
        let parts = project["model"]["parts"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let entity = &reference.entity;
        if entity.revision != revision {
            return Err(Error::domain(
                "STALE_ENTITY",
                "The model was rebuilt after you selected this geometry; select it again",
            ));
        }
        if !seen.insert((
            workspace.to_string(),
            entity.instance_id.clone(),
            entity.entity_id.clone(),
        )) {
            return Err(Error::domain("INVALID_REQUEST", "Duplicate reference"));
        }
        let part = parts
            .iter()
            .find(|part| part["instance_id"] == entity.instance_id)
            .ok_or_else(|| Error::domain("STALE_ENTITY", "Referenced part no longer exists"))?;
        let (kind, number) = entity
            .entity_id
            .split_once(':')
            .ok_or_else(|| Error::domain("STALE_ENTITY", "Invalid referenced entity"))?;
        let number = number
            .parse::<u64>()
            .map_err(|_| Error::domain("STALE_ENTITY", "Invalid referenced topology index"))?;
        let valid = match kind {
            "part" => number == 0,
            "face" => number < part["face_count"].as_u64().unwrap_or(0),
            "edge" => number < part["edge_count"].as_u64().unwrap_or(0),
            _ => false,
        };
        if !valid {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Referenced geometry does not belong to this revision",
            ));
        }
        for extra in &reference.fill_entities {
            if extra.revision != revision {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "The model was rebuilt after you selected this geometry; select it again",
                ));
            }
            let extra_part = parts
                .iter()
                .find(|part| part["instance_id"] == extra.instance_id)
                .ok_or_else(|| Error::domain("STALE_ENTITY", "Referenced part no longer exists"))?;
            let Some((extra_kind, extra_number)) = extra.entity_id.split_once(':') else {
                return Err(Error::domain("STALE_ENTITY", "Invalid referenced entity"));
            };
            if !matches!(kind, "face" | "edge") || extra_kind != kind {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    format!(
                        "A fill selection must contain only {} entities like its primary reference; got {}",
                        if kind == "edge" { "edge" } else { "face" },
                        extra.entity_id
                    ),
                ));
            }
            let count_field = if kind == "edge" {
                "edge_count"
            } else {
                "face_count"
            };
            let valid_extra = extra_number
                .parse::<u64>()
                .ok()
                .is_some_and(|n| n < extra_part[count_field].as_u64().unwrap_or(0));
            if !valid_extra {
                return Err(Error::domain(
                    "STALE_ENTITY",
                    "Referenced geometry does not belong to this revision",
                ));
            }
        }
        let features = part["features"]
            .as_object()
            .map(|features| {
                features
                    .iter()
                    .filter(|(_, ids)| {
                        ids.as_array()
                            .is_some_and(|ids| ids.iter().any(|id| id == &entity.entity_id))
                    })
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let label = if kind == "face" && part["accuracy"] == "mesh" {
            "Mesh surface".into()
        } else if features.is_empty() {
            kind_label(kind).to_string()
        } else {
            features.join(", ")
        };
        chips.push(ChatReference {
            letter: letter(letter_offset + index),
            instance_id: entity.instance_id.clone(),
            entity_id: entity.entity_id.clone(),
            part: part["name"]
                .as_str()
                .unwrap_or(&entity.instance_id)
                .to_string(),
            label,
            file: part["source"]["file"].as_str().map(str::to_string),
            line: part["source"]["line"].as_u64(),
            model_entry: project.get("model_entry").filter(|v| v.is_object()).cloned(),
            workspace_id: reference.workspace_id.clone(),
        });
    }
    Ok(chips)
}

pub fn validate_image(image: &Option<String>) -> Result<()> {
    if let Some(image) = image
        && (image.len() > MAX_IMAGE_BYTES
            || !image
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')))
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The attached image must be a base64 PNG up to 1 MiB",
        ));
    }
    Ok(())
}

pub fn validate_images(images: &[String]) -> Result<()> {
    if images.len() > MAX_REFERENCES {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("Attach at most {MAX_REFERENCES} images"),
        ));
    }
    for image in images {
        validate_image(&Some(image.clone()))?;
    }
    Ok(())
}

/// One line for history, so later turns still know what an earlier message meant.
pub fn history_note(chips: &[ChatReference]) -> String {
    let items = chips
        .iter()
        .map(|chip| {
            format!(
                "{}={} {} ({}{})",
                chip.letter,
                chip.part,
                chip.label.to_lowercase(),
                chip.entity_id,
                chip.file
                    .as_ref()
                    .map(|file| format!(", {file}"))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("[Referenced geometry, earlier revision: {items}]")
}

/// Normalizes Explorer folder paths: project-relative, `/`-separated, no
/// `.`/`..` segments. Duplicates are dropped; order is kept.
pub fn validate_folders(folders: &[String]) -> Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut valid = Vec::with_capacity(folders.len());
    for folder in folders {
        let path = folder.trim().replace('\\', "/");
        let path = path.trim_end_matches('/');
        if path.is_empty()
            || path.starts_with('/')
            || path.len() > 512
            || path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Referenced folders must be project-relative paths",
            ));
        }
        if seen.insert(path.to_string()) {
            valid.push(path.to_string());
        }
    }
    if valid.len() > MAX_FOLDERS {
        return Err(Error::domain(
            "INVALID_REQUEST",
            format!("Attach at most {MAX_FOLDERS} folders"),
        ));
    }
    Ok(valid)
}

/// One line for history, so later turns still know which folders were meant.
pub fn folder_note(folders: &[String]) -> String {
    format!("[Referenced folders: {}]", folders.join(", "))
}

/// Describes each referenced folder from the project source catalog
/// (`{"files":[{"path","description","builders":[...]}]}`), bounded so a large
/// tree cannot crowd out the conversation.
pub fn folder_context(folders: &[String], catalog: Result<Value>) -> String {
    let mut text = String::from(
        "The user referenced these project folders in the Explorer and attached them to the message below. \
Paths are relative to the project root; use read_source and search_source on the listed files. \
\"this folder\" means the folder below when only one is listed.\n<folders>\n",
    );
    let files = match catalog {
        Ok(catalog) => catalog["files"].as_array().cloned().unwrap_or_default(),
        Err(error) => {
            for folder in folders {
                text.push_str(&format!(
                    "<folder path=\"{folder}\" unavailable=\"{}\"/>\n",
                    error.to_string().replace('"', "'")
                ));
            }
            text.push_str("</folders>\n");
            return text;
        }
    };
    let mut budget = MAX_FOLDER_BYTES;
    for folder in folders {
        let prefix = format!("{folder}/");
        let mut inside = files
            .iter()
            .filter(|file| {
                file["path"]
                    .as_str()
                    .is_some_and(|path| path.starts_with(&prefix))
            })
            .collect::<Vec<_>>();
        inside.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
        if inside.is_empty() {
            text.push_str(&format!(
                "<folder path=\"{folder}\" missing=\"no project files under this path\"/>\n"
            ));
            continue;
        }
        text.push_str(&format!(
            "<folder path=\"{folder}\" files=\"{}\">\n",
            inside.len()
        ));
        let mut shown = 0;
        for file in &inside {
            let path = file["path"].as_str().unwrap_or_default();
            let models = file["builders"]
                .as_array()
                .map(|builders| {
                    builders
                        .iter()
                        .filter(|builder| builder["available"] == true)
                        .filter_map(|builder| {
                            let label = builder["label"].as_str()?;
                            Some(match builder["kind"].as_str() {
                                Some(kind) => format!("{label} ({kind})"),
                                None => label.to_string(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let description = file["description"].as_str().unwrap_or_default().trim();
            let mut line = format!("- {path}");
            if !description.is_empty() {
                line.push_str(&format!(" — {}", truncate(description, 200).0));
            }
            if !models.is_empty() {
                line.push_str(&format!(" [entries: {}]", models.join(", ")));
            }
            line.push('\n');
            if shown >= MAX_FOLDER_ENTRIES || line.len() > budget {
                break;
            }
            budget -= line.len();
            shown += 1;
            text.push_str(&line);
        }
        if shown < inside.len() {
            text.push_str(&format!(
                "- … {} more files omitted for context budget\n",
                inside.len() - shown
            ));
        }
        text.push_str("</folder>\n");
    }
    text.push_str("</folders>\n");
    text
}

fn truncate(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// Inspects references and reads their component files. Exact inspection can
/// be unavailable (for example during worker recovery); that is reported in
/// the context instead of failing the user's turn.
pub struct Request<'a> {
    pub workspace: &'a str,
    pub revision: &'a str,
    pub pose_version: u64,
    pub entities: &'a [Entity],
    pub fill_entities: &'a [Vec<Entity>],
    pub chips: &'a [ChatReference],
    pub image: Option<String>,
    /// CLI backends receive text only; they can call capture_views with single=true.
    pub image_supported: bool,
}
pub async fn resolve(tools: &dyn ToolExecutor, request: Request<'_>) -> Result<Resolved> {
    let Request {
        workspace,
        revision,
        pose_version,
        entities,
        fill_entities,
        chips,
        image,
        image_supported,
    } = request;
    if chips.is_empty() {
        let image = if image_supported { image } else { None };
        let images = image.clone().into_iter().collect();
        return Ok(Resolved {
            text: if image.is_some() {
                "The user attached a reference image to the message below.\n".into()
            } else {
                String::new()
            },
            image,
            images,
        });
    }
    // Expand fill groups so inspection measures all member faces/edges before aggregating each group into one entry.
    let mut inspect_entities: Vec<Entity> = Vec::with_capacity(entities.len());
    for (index, primary) in entities.iter().enumerate() {
        if !inspect_entities
            .iter()
            .any(|item| same_entity(item, primary))
        {
            inspect_entities.push(primary.clone());
        }
        if let Some(group) = fill_entities.get(index) {
            for extra in group {
                if !inspect_entities.iter().any(|item| same_entity(item, extra)) {
                    inspect_entities.push(extra.clone());
                }
            }
        }
    }
    let mut trace_error = None;
    // A native model has no history names to trace, so its published data
    // answers when exact inspection would first rebuild the assembly.
    let displayed = tools
        .display_selection(workspace, revision, &inspect_entities)
        .await;
    let display = displayed.is_some();
    let mut properties = if let Some(value) = displayed {
        value
    } else {
        // History names replay the build once per worker with tracing and tie each
        // face/edge to the CadQuery call that created it. Tracing can be refused
        // (mesh revisions, nondeterministic builds); plain properties still help.
        let mut inspected = tools
            .call(
                "inspect",
                json!({"workspace_id":workspace,"revision":revision,"entities":inspect_entities,"pose_version":pose_version,"history_names":true}),
            )
            .await;
        if let Err(error) = &inspected {
            trace_error = Some(error.to_string());
            inspected = tools
                .call(
                    "inspect",
                    json!({"workspace_id":workspace,"revision":revision,"entities":inspect_entities,"pose_version":pose_version}),
                )
                .await;
        }
        match inspected {
            Ok(value) => value,
            Err(error) => json!({"unavailable": error.to_string()}),
        }
    };
    let origins = chips
        .iter()
        .enumerate()
        .map(|(index, chip)| {
            origin(&properties, &chip.instance_id, &chip.entity_id).or_else(|| {
                fill_entities.get(index).and_then(|group| {
                    group
                        .iter()
                        .find_map(|extra| origin(&properties, &extra.instance_id, &extra.entity_id))
                })
            })
        })
        .collect::<Vec<_>>();
    strip_history(&mut properties);
    aggregate_fill_properties(&mut properties, entities, fill_entities);
    let mut components = Vec::with_capacity(chips.len());
    for (index, chip) in chips.iter().enumerate() {
        // A feature is named only if every selected face or edge lies on this
        // part and the build records the same one for all of them.
        let group = fill_entities.get(index).map_or(&[][..], Vec::as_slice);
        let ids = if chip.entity_id.starts_with("part:")
            || group
                .iter()
                .any(|extra| extra.instance_id != chip.instance_id)
        {
            vec![]
        } else {
            std::iter::once(chip.entity_id.as_str())
                .chain(group.iter().map(|extra| extra.entity_id.as_str()))
                .collect()
        };
        components.push(
            tools
                .component_source(workspace, revision, &chip.instance_id, &ids)
                .await,
        );
    }
    let linked = components.iter().any(Option::is_some);
    let references = chips
        .iter()
        .zip(&origins)
        .enumerate()
        .map(|(index, (chip, origin))| {
            let mut reference = json!({
                "letter": chip.letter,
                "part": chip.part,
                "entity": {"revision": revision, "instance_id": chip.instance_id, "entity_id": chip.entity_id},
                "label": chip.label,
                "published_by": chip.file.as_ref().map(|file| json!({"file": file, "line": chip.line})),
            });
            if let Some(ws) = &chip.workspace_id {
                reference["workspace_id"] = json!(ws);
            }
            if let Some(group) = fill_entities.get(index).filter(|group| !group.is_empty()) {
                let mut ids = BTreeSet::new();
                ids.insert((&chip.instance_id, &chip.entity_id));
                for extra in group {
                    ids.insert((&extra.instance_id, &extra.entity_id));
                }
                if chip.entity_id.starts_with("edge:") {
                    reference["selection"] = json!(format!(
                        "One edge chain made of {} tangent-connected segments; the measured properties (length, bounds) cover the whole chain.",
                        ids.len()
                    ));
                    reference["segments"] = json!(ids.len());
                } else {
                    reference["selection"] = json!(format!(
                        "One face region made of {} faces; the measured properties (area, bounds) cover the whole region.",
                        ids.len()
                    ));
                }
            }
            if let Some(origin) = origin {
                reference["created_by"] = origin.clone();
            }
            if let Some(component) = &components[index] {
                reference["component_source"] = json!(component);
            }
            reference
        })
        .collect::<Vec<_>>();
    let mesh = properties["accuracy"] == "mesh";
    let traced = origins.iter().any(Option::is_some);
    let mut text = if mesh {
        mesh_lead(tools, workspace, revision, chips, &properties).await
    } else {
        String::new()
    };
    text.push_str(
        "The user selected this geometry in the viewport and attached it to the message below. \
Letters match the badges in the user's viewport screenshot; with one reference the user may say \"this\". \
Entity IDs are scoped to the stated revision and are already resolved, \
so do not ask the user which feature they meant. ",
    );
    text.push_str(if display {
        "The properties below are measured from the published display mesh: positions, normals, face areas and straight edges are reliable, \
while bounds, centers and lengths of curved geometry are within `tolerance_mm`. Read exact dimensions from the native document; inspect only if you need an exact curved measurement. "
    } else {
        "The properties below are exact, so do not re-inspect them. "
    });
    text.push_str(if mesh {
        "Properties are measured from the STL triangles. A reading above is that measurement. A selected surface may group adjacent coplanar triangles, and a selected edge may group the tangent segments of one curve.\n"
    } else if traced {
        "`created_by` is traced from the build: `calls[0]` is the CadQuery operation that created the face or edge, \
followed by the caller chain (outermost last). Explain the feature from that code. `positional: true` means the name depends on call order, \
which is still exact for this revision. `published_by` is only where the part was shown.\n"
    } else {
        "`published_by` is where the part was shown; face/edge provenance could not be traced, \
so match the properties (world_center, normal, size) to the code that produced them.\n"
    });
    if let Some(error) = trace_error.filter(|_| !mesh && !traced) {
        text.push_str(&format!("History tracing was unavailable: {error}\n"));
    }
    if linked {
        text.push_str("`component_source` is the file and part that define a linked component: open that path with open_native_model and edit it there, not in the assembly.\n");
    }
    text.push_str("<references>\n");
    let mut context = json!({"workspace_id": workspace, "revision": revision, "pose_version": pose_version, "units": "mm", "references": references});
    context[if display {
        "display_properties"
    } else if mesh {
        "mesh_properties"
    } else {
        "exact_properties"
    }] = properties;
    text.push_str(&serde_json::to_string_pretty(&context)?);
    text.push_str("\n</references>\n");
    // Creating code first: it explains the selected face; the publishing file
    // is often a generated entry point or an assembly.
    let mut files = Vec::new();
    for origin in origins.iter().flatten() {
        for call in origin["calls"].as_array().into_iter().flatten().take(2) {
            if let Some(file) = call["file"].as_str() {
                files.push(file.to_string());
            }
        }
    }
    files.extend(chips.iter().filter_map(|chip| chip.file.clone()));
    let mut seen = BTreeSet::new();
    let files = files
        .into_iter()
        .filter(|file| file.ends_with(".py") && seen.insert(file.clone()))
        .collect::<Vec<_>>();
    let mut budget = MAX_SOURCE_BYTES;
    for file in files {
        if budget == 0 {
            text.push_str(&format!(
                "<source path=\"{file}\" omitted=\"context budget\"/>\n"
            ));
            continue;
        }
        match tools
            .call(
                "read_source",
                json!({"workspace_id":workspace,"version":revision,"path":file}),
            )
            .await
        {
            Ok(value) => {
                let source = value["source"].as_str().unwrap_or_default();
                let (shown, cut) = truncate(source, MAX_FILE_BYTES.min(budget));
                budget -= shown.len();
                text.push_str(&format!(
                    "<source path=\"{file}\" revision=\"{revision}\"{}>\n{shown}\n</source>\n",
                    if cut {
                        " truncated=\"true; use search_source or paged read_source for the rest\""
                    } else {
                        ""
                    }
                ));
            }
            Err(error) => text.push_str(&format!(
                "<source path=\"{file}\" unavailable=\"{}\"/>\n",
                error.to_string().replace('"', "'")
            )),
        }
    }
    let image = if image_supported { image } else { None };
    if image.is_none() && chips.len() > 1 {
        text.push_str("No screenshot is attached. Rendered captures (capture_views) do not draw the selection badges; \
locate references by their world_center and bounds instead.\n");
    }
    let images = image.clone().into_iter().collect();
    Ok(Resolved {
        text,
        image,
        images,
    })
}

fn same_entity(lhs: &Entity, rhs: &Entity) -> bool {
    lhs.revision == rhs.revision
        && lhs.instance_id == rhs.instance_id
        && lhs.entity_id == rhs.entity_id
}

fn vec3(value: &Value) -> Option<[f64; 3]> {
    let arr = value.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?])
}

fn union_bounds(members: &[&Value], field: &str) -> Option<Value> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut found = false;
    for member in members {
        let Some(b_min) = vec3(&member[field]["min"]) else {
            continue;
        };
        let Some(b_max) = vec3(&member[field]["max"]) else {
            continue;
        };
        found = true;
        for axis in 0..3 {
            min[axis] = min[axis].min(b_min[axis]);
            max[axis] = max[axis].max(b_max[axis]);
        }
    }
    if !found {
        return None;
    }
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    Some(json!({"min": min, "max": max, "size": size}))
}

/// Weighted mean of a vector field; weights come from `weight_field` (area for faces,
/// length for edge chains) and fall back to equal weights when the total is zero.
fn weighted_vec3(
    members: &[&Value],
    field: &str,
    weight_field: &str,
    total_area: f64,
) -> Option<[f64; 3]> {
    let mut sum = [0.0; 3];
    let mut count = 0usize;
    for member in members {
        let Some(v) = vec3(&member[field]) else {
            continue;
        };
        let weight = if total_area > 0.0 {
            member[weight_field].as_f64().unwrap_or(0.0).max(0.0)
        } else {
            1.0
        };
        for axis in 0..3 {
            sum[axis] += v[axis] * weight;
        }
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let denom = if total_area > 0.0 {
        total_area
    } else {
        count as f64
    };
    Some([sum[0] / denom, sum[1] / denom, sum[2] / denom])
}

fn normalized_weighted_vec3(
    members: &[&Value],
    field: &str,
    weight_field: &str,
    total_area: f64,
) -> Option<[f64; 3]> {
    let avg = weighted_vec3(members, field, weight_field, total_area)?;
    let len = (avg[0] * avg[0] + avg[1] * avg[1] + avg[2] * avg[2]).sqrt();
    if len > 1e-12 {
        Some([avg[0] / len, avg[1] / len, avg[2] / len])
    } else {
        None
    }
}

/// Aggregates inspected properties for each fill group into one entry.
fn aggregate_fill_properties(
    properties: &mut Value,
    entities: &[Entity],
    fill_entities: &[Vec<Entity>],
) {
    if fill_entities.iter().all(|group| group.is_empty()) {
        return;
    }
    let Some(inspected) = properties["entities"].as_array().cloned() else {
        return;
    };
    let find_inspected = |target: &Entity| {
        inspected.iter().find(|item| {
            item["reference"]["instance_id"] == target.instance_id.as_str()
                && item["reference"]["entity_id"] == target.entity_id.as_str()
        })
    };
    let mut aggregated = Vec::with_capacity(entities.len());
    for (index, primary) in entities.iter().enumerate() {
        let group = fill_entities.get(index).map(Vec::as_slice).unwrap_or(&[]);
        if group.is_empty() {
            if let Some(item) = find_inspected(primary) {
                aggregated.push(item.clone());
            }
            continue;
        }
        let mut members = Vec::new();
        let mut seen = BTreeSet::new();
        for entity in std::iter::once(primary).chain(group.iter()) {
            if seen.insert((entity.instance_id.clone(), entity.entity_id.clone())) {
                if let Some(item) = find_inspected(entity) {
                    members.push(item);
                }
            }
        }
        let Some(&first) = members.first() else {
            continue;
        };
        if members.len() == 1 {
            aggregated.push(first.clone());
            continue;
        }
        let mut agg = first.clone();
        agg["reference"] = json!({
            "revision": primary.revision,
            "instance_id": primary.instance_id,
            "entity_id": primary.entity_id,
        });
        let total_area: f64 = members.iter().filter_map(|m| m["area"].as_f64()).sum();
        if members.iter().any(|m| m["area"].is_f64()) {
            agg["area"] = json!(total_area);
        }
        let total_length: f64 = members.iter().filter_map(|m| m["length"].as_f64()).sum();
        if members.iter().any(|m| m["length"].is_f64()) {
            agg["length"] = json!(total_length);
        }
        if let Some(bounds) = union_bounds(&members, "bounds") {
            agg["bounds"] = bounds;
        }
        if let Some(world_bounds) = union_bounds(&members, "world_bounds") {
            agg["world_bounds"] = world_bounds;
        }
        // Faces weight by area; edge chains have no area, so weight by length.
        let (weight_field, total_weight) = if total_area > 0.0 {
            ("area", total_area)
        } else {
            ("length", total_length)
        };
        if let Some(center) = weighted_vec3(&members, "center", weight_field, total_weight) {
            agg["center"] = json!(center);
        }
        if let Some(world_center) =
            weighted_vec3(&members, "world_center", weight_field, total_weight)
        {
            agg["world_center"] = json!(world_center);
        }
        if let Some(normal) =
            normalized_weighted_vec3(&members, "normal", weight_field, total_weight)
        {
            agg["normal"] = json!(normal);
        }
        if let Some(world_normal) =
            normalized_weighted_vec3(&members, "world_normal", weight_field, total_weight)
        {
            agg["world_normal"] = json!(world_normal);
        }
        let mut labels = BTreeSet::new();
        for member in &members {
            for label in member["semantic_labels"].as_array().into_iter().flatten() {
                if let Some(text) = label.as_str() {
                    labels.insert(text.to_string());
                }
            }
        }
        agg["semantic_labels"] = json!(labels.into_iter().collect::<Vec<_>>());
        if let Some(surface) = first["surface_type"].as_str() {
            if !members
                .iter()
                .all(|m| m["surface_type"].as_str() == Some(surface))
            {
                agg["surface_type"] = json!("SURFACE");
            }
        }
        if let Some(curve) = first["curve_type"].as_str() {
            if !members
                .iter()
                .all(|m| m["curve_type"].as_str() == Some(curve))
            {
                agg["curve_type"] = json!("CURVE");
            }
        }
        if first["kind"] == "edge" || primary.entity_id.starts_with("edge:") {
            agg["segments"] = json!(members.len());
            // A fitted radius only describes the chain when every segment agrees.
            let radius = first["radius"].as_f64();
            let agree = radius.is_some()
                && members.iter().all(|m| {
                    m["radius"]
                        .as_f64()
                        .zip(radius)
                        .is_some_and(|(a, b)| (a - b).abs() <= 1e-6 * b.abs().max(1.0))
                });
            if !agree && let Some(object) = agg.as_object_mut() {
                object.remove("radius");
            }
        }
        // Members agree on what the selection is; the extent clause differs
        // by member, so the group's own is measured from its united bounds.
        let what = |reading: &str| {
            reading
                .split(" Spans ")
                .next()
                .unwrap_or(reading)
                .to_owned()
        };
        let united_extent = {
            let point = |key: &str| -> Option<[f64; 3]> {
                let items = agg["bounds"][key].as_array()?;
                (items.len() == 3)
                    .then(|| std::array::from_fn(|axis| items[axis].as_f64().unwrap_or(0.0)))
            };
            point("min")
                .zip(point("max"))
                .map(|(min, max)| cadpad_core::geometry::axis_extent(min, max))
        };
        if let Some(object) = agg.as_object_mut() {
            let reading = first["reading"].as_str().map(what);
            let agree = reading.is_some()
                && members
                    .iter()
                    .all(|member| member["reading"].as_str().map(what) == reading);
            if !agree {
                object.remove("reading");
                object.remove("section");
            } else if let (Some(reading), true) = (
                reading,
                first["reading"]
                    .as_str()
                    .is_some_and(|r| r.contains(" Spans ")),
            ) {
                if let Some(extent) = united_extent {
                    object.insert("reading".into(), json!(format!("{reading} {extent}")));
                }
            }
        }
        aggregated.push(agg);
    }
    properties["entities"] = Value::Array(aggregated);
}

/// The traced creation site of one reference: the history names and the
/// source frames of the operation that created it.
fn origin(properties: &Value, instance_id: &str, entity_id: &str) -> Option<Value> {
    let item = properties["entities"].as_array()?.iter().find(|item| {
        item["reference"]["instance_id"] == instance_id
            && item["reference"]["entity_id"] == entity_id
    })?;
    let names = item["history_references"].as_array()?;
    let calls = names
        .iter()
        .find_map(|name| name["source"].as_array().filter(|calls| !calls.is_empty()))?;
    Some(json!({
        "history_names": names.iter().filter_map(|name| name["name"].as_str()).collect::<Vec<_>>(),
        "positional": names.iter().any(|name| name["positional"] == true),
        "calls": calls,
    }))
}

/// History references are restated as `created_by`; drop the raw copies and
/// hashes so they do not crowd the context.
fn strip_history(properties: &mut Value) {
    if let Some(items) = properties["entities"].as_array_mut() {
        for item in items {
            if let Some(item) = item.as_object_mut() {
                item.remove("history_references");
                item.remove("history_references_status");
                item.remove("history_references_reason");
                item.remove("anchor");
                item.remove("circular_definition");
            }
        }
    }
    if let Some(properties) = properties.as_object_mut() {
        properties.remove("history_names");
    }
}

fn selection_readings(properties: &Value, chips: &[ChatReference]) -> String {
    let entities = properties["entities"].as_array();
    let mut lines = Vec::new();
    for chip in chips {
        let Some(reading) = entities
            .and_then(|entities| {
                entities.iter().find(|item| {
                    item["reference"]["instance_id"] == chip.instance_id.as_str()
                        && item["reference"]["entity_id"] == chip.entity_id.as_str()
                })
            })
            .and_then(|item| item["reading"].as_str())
        else {
            continue;
        };
        lines.push(format!("{}: {reading}", chip.letter));
    }
    if lines.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "Measured reading of the selection. This is the face; do not reclassify it from the screenshot.\n",
    );
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

async fn mesh_lead(
    tools: &dyn ToolExecutor,
    workspace: &str,
    revision: &str,
    chips: &[ChatReference],
    properties: &Value,
) -> String {
    let mut text = selection_readings(properties, chips);
    if let Some(line) = recorded_producer(tools, workspace, revision, chips).await {
        text.push_str(&line);
    }
    text
}

async fn recorded_producer(
    tools: &dyn ToolExecutor,
    workspace: &str,
    revision: &str,
    chips: &[ChatReference],
) -> Option<String> {
    let chip = chips.first()?;
    let workspace = chip.workspace_id.as_deref().unwrap_or(workspace);
    let value = tools
        .call(
            "trace_part_source",
            json!({
                "workspace_id": workspace,
                "revision": revision,
                "instance_id": chip.instance_id,
            }),
        )
        .await
        .ok()?;
    Some(match value.get("produced_by") {
        Some(produced) => {
            let file = produced["file"].as_str()?;
            let line = produced["line"].as_u64()?;
            let builder = produced["builder"].as_str()?;
            format!("This mesh was written by {file}:{line}, part {builder}.\n")
        }
        None => {
            "No builder was recorded for this mesh. Do not infer one from the file name.\n".into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Value {
        json!({"revision":"r1","model":{"parts":[{"instance_id":"plate","name":"plate","face_count":6,"edge_count":12,
            "features":{"top":["face:5"]},"source":{"file":"parts/plate.py","line":7}}]}})
    }
    fn entity(id: &str) -> Entity {
        Entity {
            revision: "r1".into(),
            instance_id: "plate".into(),
            entity_id: id.into(),
        }
    }

    #[test]
    fn letters_follow_selection_order() {
        assert_eq!(
            [0, 1, 25, 26, 27].map(letter),
            ["A", "B", "Z", "AA", "AB"].map(String::from)
        );
    }

    #[test]
    fn chips_use_semantic_names_and_component_files() {
        let chips = summarize(&project(), &[entity("face:5"), entity("edge:3")]).unwrap();
        assert_eq!(chips[0].label, "top");
        assert_eq!(chips[0].file.as_deref(), Some("parts/plate.py"));
        assert_eq!(chips[1].label, "Edge");
        assert_eq!(chips[1].letter, "B");
    }

    #[test]
    fn stale_and_out_of_range_references_are_rejected() {
        let mut stale = entity("face:1");
        stale.revision = "r0".into();
        assert_eq!(
            summarize(&project(), &[stale]).unwrap_err().code(),
            "STALE_ENTITY"
        );
        assert_eq!(
            summarize(&project(), &[entity("face:6")])
                .unwrap_err()
                .code(),
            "STALE_ENTITY"
        );
        assert_eq!(
            summarize(&project(), &[entity("face:1"), entity("face:1")])
                .unwrap_err()
                .code(),
            "INVALID_REQUEST"
        );
    }

    #[test]
    fn folders_are_project_relative_and_deduplicated() {
        assert_eq!(
            validate_folders(&["parts/".into(), "parts".into(), "a\\b".into()]).unwrap(),
            ["parts", "a/b"].map(String::from)
        );
        for bad in ["", "/etc", "../x", "a/./b", "a//b", "C:/x"] {
            assert!(validate_folders(&[bad.into()]).is_err(), "{bad}");
        }
        assert!(
            validate_folders(
                &(0..=MAX_FOLDERS)
                    .map(|i| format!("f{i}"))
                    .collect::<Vec<_>>()
            )
            .is_err()
        );
    }

    #[test]
    fn folder_context_lists_files_under_the_folder_only() {
        let catalog = json!({"files":[
            {"path":"parts/plate.py","description":"Base plate","builders":[{"label":"build","kind":"part","available":true}]},
            {"path":"parts/sub/pin.py","description":"","builders":[]},
            {"path":"partsx/other.py","description":"","builders":[]},
            {"path":"model.py","description":"","builders":[]}
        ]});
        let text = folder_context(&["parts".into(), "empty".into()], Ok(catalog));
        assert!(text.contains("- parts/plate.py — Base plate [entries: build (part)]"));
        assert!(text.contains("- parts/sub/pin.py"));
        assert!(!text.contains("partsx/other.py"));
        assert!(!text.contains("model.py"));
        assert!(text.contains("<folder path=\"empty\" missing="));
    }

    #[test]
    fn images_are_bounded_base64() {
        assert!(validate_image(&Some("iVBORw0KGgo=".into())).is_ok());
        assert!(validate_image(&Some("data:image/png;base64,xx".into())).is_err());
        assert!(validate_image(&Some("A".repeat(MAX_IMAGE_BYTES + 1))).is_err());
    }

    struct Traced {
        trace: bool,
        reads: std::sync::Mutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl ToolExecutor for Traced {
        async fn call(&self, name: &str, args: Value) -> Result<Value> {
            match name {
                "inspect" if args["history_names"] == true && !self.trace => {
                    Err(Error::domain("HISTORY_TRACE_MISMATCH", "replay differed"))
                }
                "inspect" => {
                    let mut item = json!({"reference":{"instance_id":"plate","entity_id":"face:5"},
                        "kind":"face","world_center":[1,2,3],"anchor":{"kind":"geometry_center"}});
                    if args["history_names"] == true {
                        item["history_references"] = json!([{"name":"parts/tab.py:tab/box#0@frame>tab#1/left",
                            "positional":true,"exact_hash":"x","source":[
                                {"file":"parts/tab.py","line":4,"function":"tab"},
                                {"file":"parts/frame.py","line":9,"function":"frame"}]}]);
                    }
                    Ok(json!({"accuracy":"exact","entities":[item]}))
                }
                "read_source" => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push(args["path"].as_str().unwrap().into());
                    Ok(json!({"source":"def tab(): ..."}))
                }
                other => unreachable!("unexpected tool {other}"),
            }
        }
    }

    async fn resolve_traced(trace: bool) -> (Resolved, Vec<String>) {
        let tools = Traced {
            trace,
            reads: Default::default(),
        };
        let entities = [entity("face:5")];
        let chips = summarize(&project(), &entities).unwrap();
        let resolved = resolve(
            &tools,
            Request {
                workspace: "ws",
                revision: "r1",
                pose_version: 0,
                entities: &entities,
                fill_entities: &[],
                chips: &chips,
                image: None,
                image_supported: true,
            },
        )
        .await
        .unwrap();
        (resolved, tools.reads.into_inner().unwrap())
    }

    /// Measures from display data; any `inspect` call would be a rebuild.
    struct Displayed;
    #[async_trait::async_trait]
    impl ToolExecutor for Displayed {
        async fn call(&self, name: &str, _: Value) -> Result<Value> {
            assert_ne!(name, "inspect");
            Ok(json!({"source": ""}))
        }
        async fn display_selection(&self, _: &str, _: &str, picked: &[Entity]) -> Option<Value> {
            Some(
                json!({"accuracy": "display", "tolerance_mm": 0.1, "entities": [
                    {"reference": picked[0], "kind": "face", "area": 12.5}
                ]}),
            )
        }
    }

    #[tokio::test]
    async fn display_measurements_replace_inspection_and_state_their_accuracy() {
        let entities = [entity("face:5")];
        let chips = summarize(&project(), &entities).unwrap();
        let resolved = resolve(
            &Displayed,
            Request {
                workspace: "ws",
                revision: "r1",
                pose_version: 0,
                entities: &entities,
                fill_entities: &[],
                chips: &chips,
                image: None,
                image_supported: true,
            },
        )
        .await
        .unwrap();
        assert!(resolved.text.contains("\"display_properties\""));
        assert!(resolved.text.contains("12.5"));
        assert!(!resolved.text.contains("properties below are exact"));
    }

    #[tokio::test]
    async fn traced_references_point_at_the_creating_code() {
        let (resolved, reads) = resolve_traced(true).await;
        assert!(resolved.text.contains("\"created_by\""));
        assert!(resolved.text.contains("\"function\": \"tab\""));
        assert!(!resolved.text.contains("history_references"));
        assert!(!resolved.text.contains("anchor"));
        assert_eq!(reads, ["parts/tab.py", "parts/frame.py", "parts/plate.py"]);
    }

    #[tokio::test]
    async fn refused_tracing_falls_back_to_exact_properties() {
        let (resolved, reads) = resolve_traced(false).await;
        assert!(!resolved.text.contains("\"created_by\""));
        assert!(resolved.text.contains("world_center"));
        assert!(resolved.text.contains("History tracing was unavailable"));
        assert_eq!(reads, ["parts/plate.py"]);
    }

    #[tokio::test]
    async fn mesh_selection_states_the_reading_and_whether_a_builder_was_recorded() {
        struct MeshTools {
            produced_by: Option<Value>,
            calls: std::sync::Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl ToolExecutor for MeshTools {
            async fn call(&self, name: &str, _args: Value) -> Result<Value> {
                self.calls.lock().unwrap().push(name.into());
                match name {
                    "inspect" => Ok(json!({
                        "accuracy": "mesh",
                        "entities": [{
                            "reference": {"instance_id": "plate", "entity_id": "face:5"},
                            "kind": "face",
                            "reading": "Planar cut along a round section, not a local flat on the crest.",
                            "surface_type": "PLANE"
                        }]
                    })),
                    "trace_part_source" => Ok(match &self.produced_by {
                        Some(produced) => json!({"produced_by": produced}),
                        None => json!({"asset_path": "knob_before_round.stl"}),
                    }),
                    "read_source" => Ok(json!({"source": "def knob(): ..."})),
                    other => unreachable!("unexpected tool {other}"),
                }
            }
        }
        let entities = [entity("face:5")];
        let chips = summarize(&project(), &entities).unwrap();
        let open = || Request {
            workspace: "ws",
            revision: "r1",
            pose_version: 0,
            entities: &entities,
            fill_entities: &[],
            chips: &chips,
            image: None,
            image_supported: true,
        };
        let unrecorded = MeshTools {
            produced_by: None,
            calls: Default::default(),
        };
        let resolved = resolve(&unrecorded, open()).await.unwrap();
        assert!(
            resolved
                .text
                .starts_with("Measured reading of the selection.")
        );
        assert!(
            resolved
                .text
                .contains("A: Planar cut along a round section, not a local flat on the crest.")
        );
        assert!(resolved.text.contains(
            "No builder was recorded for this mesh. Do not infer one from the file name."
        ));
        assert!(
            resolved
                .text
                .contains("A reading above is that measurement.")
        );
        assert_eq!(
            unrecorded
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|name| name.as_str() == "trace_part_source")
                .count(),
            1
        );

        let recorded = MeshTools {
            produced_by: Some(json!({"file": "parts/knobs.py", "line": 40, "builder": "knob"})),
            calls: Default::default(),
        };
        let resolved = resolve(&recorded, open()).await.unwrap();
        assert!(
            resolved
                .text
                .contains("This mesh was written by parts/knobs.py:40, part knob.")
        );
    }

    #[test]
    fn disagreeing_mesh_readings_are_dropped() {
        let mut properties = json!({"entities": [
            {"reference": {"instance_id": "m", "entity_id": "face:1"}, "reading": "Plane", "section": {"spans_section": true}, "area": 1.0, "semantic_labels": []},
            {"reference": {"instance_id": "m", "entity_id": "face:2"}, "reading": "Not one plane", "area": 1.0, "semantic_labels": []}
        ]});
        let primary = Entity {
            revision: "r".into(),
            instance_id: "m".into(),
            entity_id: "face:1".into(),
        };
        let extra = Entity {
            revision: "r".into(),
            instance_id: "m".into(),
            entity_id: "face:2".into(),
        };
        aggregate_fill_properties(&mut properties, &[primary], &[vec![extra]]);
        assert!(properties["entities"][0].get("reading").is_none());
        assert!(properties["entities"][0].get("section").is_none());
    }

    #[test]
    fn agreeing_mesh_readings_get_the_extent_of_the_whole_group() {
        let face = |id: &str, min: [f64; 3], max: [f64; 3]| {
            json!({"reference": {"instance_id": "m", "entity_id": id},
                "reading": format!("Plane with normal +X. {}", cadpad_core::geometry::axis_extent(min, max)),
                "bounds": {"min": min, "max": max, "size": [0.0, 0.0, 0.0]},
                "area": 1.0, "semantic_labels": []})
        };
        let mut properties = json!({"entities": [
            face("face:1", [7.0, 5.0, 36.8], [7.0, 12.4, 42.0]),
            face("face:2", [7.0, 5.0, 42.0], [7.0, 12.4, 48.5])
        ]});
        let entity = |id: &str| Entity {
            revision: "r".into(),
            instance_id: "m".into(),
            entity_id: id.into(),
        };
        aggregate_fill_properties(
            &mut properties,
            &[entity("face:1")],
            &[vec![entity("face:2")]],
        );
        assert_eq!(
            properties["entities"][0]["reading"],
            "Plane with normal +X. Spans Z 36.80–48.50 mm (11.70 mm tall), X 7.00, Y 5.00–12.40."
        );
    }

    #[tokio::test]
    async fn image_only_attachments_keep_the_image() {
        struct NoTools;
        #[async_trait::async_trait]
        impl ToolExecutor for NoTools {
            async fn call(&self, _: &str, _: Value) -> Result<Value> {
                unreachable!("image-only resolve does not call tools")
            }
        }
        let resolved = resolve(
            &NoTools,
            Request {
                workspace: "ws",
                revision: "r1",
                pose_version: 0,
                entities: &[],
                fill_entities: &[],
                chips: &[],
                image: Some("iVBORw0KGgo=".into()),
                image_supported: true,
            },
        )
        .await
        .unwrap();
        assert!(resolved.text.contains("reference image"));
        assert_eq!(resolved.image.as_deref(), Some("iVBORw0KGgo="));
    }

    #[test]
    fn summarize_multi_spans_multiple_models_with_sequential_letters() {
        let mut projects = BTreeMap::new();
        projects.insert("ws-a".to_string(), project());
        projects.insert(
            "ws-b".to_string(),
            json!({
                "revision": "r2",
                "model_entry": {"entry":"parts/clamp.py","builder":"jaw"},
                "model": {
                    "parts": [{
                        "instance_id": "plate",
                        "name": "Clamp Jaw",
                        "face_count": 6,
                        "edge_count": 12,
                        "features": {"front": ["face:2"]},
                        "source": {"file": "parts/clamp.py", "line": 12}
                    }]
                }
            }),
        );
        let refs = vec![
            AttachedReference {
                workspace_id: Some("ws-a".into()),
                entity: Entity {
                    revision: "r1".into(),
                    instance_id: "plate".into(),
                    entity_id: "face:5".into(),
                },
                fill_entities: Vec::new(),
            },
            AttachedReference {
                workspace_id: Some("ws-b".into()),
                entity: Entity {
                    revision: "r2".into(),
                    instance_id: "plate".into(),
                    entity_id: "face:2".into(),
                },
                fill_entities: Vec::new(),
            },
        ];
        let chips = summarize_multi(&projects, "ws-a", &refs).unwrap();
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].letter, "A");
        assert_eq!(chips[0].workspace_id.as_deref(), Some("ws-a"));
        assert_eq!(chips[0].file.as_deref(), Some("parts/plate.py"));
        assert_eq!(chips[1].letter, "B");
        assert_eq!(chips[1].workspace_id.as_deref(), Some("ws-b"));
        assert_eq!(chips[1].model_entry.as_ref().unwrap()["builder"], "jaw");
        assert_eq!(chips[1].part, "Clamp Jaw");
        assert_eq!(chips[1].label, "front");
        assert_eq!(chips[1].file.as_deref(), Some("parts/clamp.py"));

        // Continuing a conversation after 7 prior references starts at H, I.
        let continued = summarize_multi_from(&projects, "ws-a", &refs, 7).unwrap();
        assert_eq!(continued[0].letter, "H");
        assert_eq!(continued[1].letter, "I");

        // More than 26 faces in a single message or conversation roll over cleanly to AA, AB.
        let many_project = json!({
            "revision": "r1",
            "model": {
                "parts": [{
                    "instance_id": "plate",
                    "name": "Plate",
                    "face_count": 40,
                    "edge_count": 12,
                    "features": {},
                    "source": {"file": "parts/plate.py", "line": 4}
                }]
            }
        });
        let many_entities = (0..28)
            .map(|i| Entity {
                revision: "r1".into(),
                instance_id: "plate".into(),
                entity_id: format!("face:{i}"),
            })
            .collect::<Vec<_>>();
        let many_chips = summarize(&many_project, &many_entities).unwrap();
        assert_eq!(many_chips.len(), 28);
        assert_eq!(many_chips[0].letter, "A");
        assert_eq!(many_chips[25].letter, "Z");
        assert_eq!(many_chips[26].letter, "AA");
        assert_eq!(many_chips[27].letter, "AB");
    }

    #[tokio::test]
    async fn edge_fill_chains_are_accepted_and_aggregated_as_one_edge() {
        let mut projects = BTreeMap::new();
        projects.insert(String::new(), project());
        let reference = |extras: Vec<Entity>| AttachedReference {
            workspace_id: None,
            entity: entity("edge:3"),
            fill_entities: extras,
        };
        let refs = [reference(vec![
            entity("edge:3"),
            entity("edge:4"),
            entity("edge:5"),
        ])];
        let chips = summarize_multi(&projects, "", &refs).unwrap();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].entity_id, "edge:3");
        assert_eq!(chips[0].label, "Edge");

        let mixed =
            summarize_multi(&projects, "", &[reference(vec![entity("face:1")])]).unwrap_err();
        assert!(
            format!("{mixed:?}").contains("INVALID_REQUEST"),
            "{mixed:?}"
        );
        let face_with_edge = AttachedReference {
            workspace_id: None,
            entity: entity("face:1"),
            fill_entities: vec![entity("edge:1")],
        };
        let err = summarize_multi(&projects, "", &[face_with_edge]).unwrap_err();
        assert!(format!("{err:?}").contains("INVALID_REQUEST"), "{err:?}");

        let err =
            summarize_multi(&projects, "", &[reference(vec![entity("edge:12")])]).unwrap_err();
        assert!(format!("{err:?}").contains("STALE_ENTITY"), "{err:?}");

        struct EdgeTools;
        #[async_trait::async_trait]
        impl ToolExecutor for EdgeTools {
            async fn call(&self, name: &str, args: Value) -> Result<Value> {
                let edge = |id: &str, len: f64, x: f64, radius: Option<f64>| {
                    let mut e = json!({
                        "reference": {"revision": "r1", "instance_id": "plate", "entity_id": id},
                        "kind": "edge", "curve_type": "CIRCLE", "length": len,
                        "center": [x, 0.0, 0.0], "world_center": [x, 0.0, 0.0],
                        "bounds": {"min": [x - 1.0, 0.0, 0.0], "max": [x + 1.0, 1.0, 0.0], "size": [2.0, 1.0, 0.0]},
                        "world_bounds": {"min": [x - 1.0, 0.0, 0.0], "max": [x + 1.0, 1.0, 0.0], "size": [2.0, 1.0, 0.0]},
                        "semantic_labels": []
                    });
                    if let Some(r) = radius {
                        e["radius"] = json!(r);
                    }
                    e
                };
                match name {
                    "inspect" => Ok(json!({"accuracy": "exact", "entities": [
                        edge("edge:3", 1.0, 0.0, Some(5.0)),
                        edge("edge:4", 3.0, 4.0, Some(5.0)),
                        edge("edge:5", 2.0, 8.0, Some(6.0)),
                    ]})),
                    "read_source" => Ok(json!({"source": "def plate(): ..."})),
                    other => unreachable!("unexpected tool {other} ({args})"),
                }
            }
        }
        let resolved = resolve(
            &EdgeTools,
            Request {
                workspace: "ws",
                revision: "r1",
                pose_version: 0,
                entities: &[refs[0].entity.clone()],
                fill_entities: &[refs[0].fill_entities.clone()],
                chips: &chips,
                image: None,
                image_supported: true,
            },
        )
        .await
        .unwrap();
        let start = resolved.text.find("<references>\n").unwrap() + "<references>\n".len();
        let end = resolved.text.find("\n</references>").unwrap();
        let parsed: Value = serde_json::from_str(&resolved.text[start..end]).unwrap();
        assert_eq!(parsed["references"][0]["segments"], 3);
        assert!(
            parsed["references"][0]["selection"]
                .as_str()
                .unwrap()
                .contains("edge chain")
        );
        let inspected = parsed["exact_properties"]["entities"].as_array().unwrap();
        assert_eq!(inspected.len(), 1);
        assert_eq!(inspected[0]["length"], 6.0);
        assert_eq!(inspected[0]["segments"], 3);
        assert_eq!(inspected[0]["world_bounds"]["min"], json!([-1.0, 0.0, 0.0]));
        assert_eq!(inspected[0]["world_bounds"]["max"], json!([9.0, 1.0, 0.0]));
        // Segment radii disagree, so no single radius is claimed for the chain.
        assert!(inspected[0].get("radius").is_none());
        // Length-weighted center: (0*1 + 4*3 + 8*2) / 6.
        let cx = inspected[0]["world_center"][0].as_f64().unwrap();
        assert!((cx - 28.0 / 6.0).abs() < 1e-9, "{cx}");
    }

    #[tokio::test]
    async fn fill_entities_are_aggregated_and_named_as_one_face() {
        let refs = [AttachedReference {
            workspace_id: None,
            entity: entity("face:1"),
            fill_entities: vec![entity("face:1"), entity("face:2"), entity("face:3")],
        }];
        let mut projects = BTreeMap::new();
        projects.insert(String::new(), project());
        let chips = summarize_multi(&projects, "", &refs).unwrap();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].letter, "A");
        assert_eq!(chips[0].label, "Face");

        struct FillTools;
        #[async_trait::async_trait]
        impl ToolExecutor for FillTools {
            async fn call(&self, name: &str, args: Value) -> Result<Value> {
                match name {
                    "inspect" => Ok(json!({
                        "accuracy": "exact",
                        "entities": [
                            {
                                "reference": {"revision": "r1", "instance_id": "plate", "entity_id": "face:1"},
                                "kind": "face",
                                "surface_type": "PLANE",
                                "area": 10.0,
                                "center": [1.0, 0.0, 0.0],
                                "world_center": [1.0, 0.0, 0.0],
                                "normal": [0.0, 0.0, 1.0],
                                "world_normal": [0.0, 0.0, 1.0],
                                "bounds": {"min": [0.0, 0.0, 0.0], "max": [2.0, 5.0, 0.0], "size": [2.0, 5.0, 0.0]},
                                "world_bounds": {"min": [0.0, 0.0, 0.0], "max": [2.0, 5.0, 0.0], "size": [2.0, 5.0, 0.0]},
                                "length": 2.0,
                                "curve_type": "LINE",
                                "semantic_labels": []
                            },
                            {
                                "reference": {"revision": "r1", "instance_id": "plate", "entity_id": "face:2"},
                                "kind": "face",
                                "surface_type": "PLANE",
                                "area": 20.0,
                                "center": [4.0, 0.0, 0.0],
                                "world_center": [4.0, 0.0, 0.0],
                                "normal": [0.0, 0.0, 1.0],
                                "world_normal": [0.0, 0.0, 1.0],
                                "bounds": {"min": [2.0, 0.0, 0.0], "max": [6.0, 5.0, 0.0], "size": [4.0, 5.0, 0.0]},
                                "world_bounds": {"min": [2.0, 0.0, 0.0], "max": [6.0, 5.0, 0.0], "size": [4.0, 5.0, 0.0]},
                                "length": 4.0,
                                "curve_type": "LINE",
                                "semantic_labels": []
                            },
                            {
                                "reference": {"revision": "r1", "instance_id": "plate", "entity_id": "face:3"},
                                "kind": "face",
                                "surface_type": "PLANE",
                                "area": 10.0,
                                "center": [7.0, 0.0, 0.0],
                                "world_center": [7.0, 0.0, 0.0],
                                "normal": [0.0, 0.0, 1.0],
                                "world_normal": [0.0, 0.0, 1.0],
                                "bounds": {"min": [6.0, 0.0, 0.0], "max": [8.0, 5.0, 0.0], "size": [2.0, 5.0, 0.0]},
                                "world_bounds": {"min": [6.0, 0.0, 0.0], "max": [8.0, 5.0, 0.0], "size": [2.0, 5.0, 0.0]},
                                "length": 2.0,
                                "curve_type": "BSPLINE",
                                "semantic_labels": []
                            }
                        ]
                    })),
                    "read_source" => Ok(json!({"source": "def plate(): ..."})),
                    other => unreachable!("unexpected tool {other} ({args})"),
                }
            }
        }

        let resolved = resolve(
            &FillTools,
            Request {
                workspace: "ws",
                revision: "r1",
                pose_version: 0,
                entities: &[refs[0].entity.clone()],
                fill_entities: &[refs[0].fill_entities.clone()],
                chips: &chips,
                image: None,
                image_supported: true,
            },
        )
        .await
        .unwrap();

        let start = resolved.text.find("<references>\n").unwrap() + "<references>\n".len();
        let end = resolved.text.find("\n</references>").unwrap();
        let parsed: Value = serde_json::from_str(&resolved.text[start..end]).unwrap();
        assert_eq!(parsed["references"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["references"][0]["label"], "Face");
        assert_eq!(parsed["references"][0]["entity"]["entity_id"], "face:1");
        let inspected = parsed["exact_properties"]["entities"].as_array().unwrap();
        assert_eq!(inspected.len(), 1);
        assert_eq!(inspected[0]["area"], 40.0);
        assert_eq!(inspected[0]["world_bounds"]["min"], json!([0.0, 0.0, 0.0]));
        assert_eq!(inspected[0]["world_bounds"]["max"], json!([8.0, 5.0, 0.0]));
        assert_eq!(inspected[0]["world_bounds"]["size"], json!([8.0, 5.0, 0.0]));
        assert_eq!(inspected[0]["world_center"], json!([4.0, 0.0, 0.0]));
        assert_eq!(inspected[0]["length"], 8.0);
        assert_eq!(inspected[0]["curve_type"], "CURVE");
        assert!(!resolved.text.contains("face:2"));
        assert!(!resolved.text.contains("face:3"));
    }
}
