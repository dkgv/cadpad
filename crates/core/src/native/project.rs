//! Native projects on disk. Discovery reads JSON only; it never executes a
//! model. Writes are atomic and preserve the previous bytes until replacement.
use super::doc::{Document, SCHEMA, VERSION};
use crate::{Error, Inputs, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const EXTENSION: &str = "cadpad";
pub const MAX_ENTRIES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub path: String,
    pub title: String,
    pub parts: usize,
    pub features: usize,
    pub parameters: usize,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Index {
    pub files: Vec<Entry>,
    pub directory: String,
    /// Models saved by a newer Cadpad. They are listed read-only with their
    /// original bytes intact and are never rewritten by this app.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only: Vec<ReadOnlyEntry>,
}

/// One newer-than-supported model discovered in a project folder.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReadOnlyEntry {
    pub path: String,
    pub version: u32,
    pub supported: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub message: String,
}

pub fn is_native_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

pub fn is_native_inputs(inputs: &Inputs) -> bool {
    is_native_path(&inputs.entry_point)
}

pub fn document_from_inputs(inputs: &Inputs) -> Result<Option<Document>> {
    if !is_native_inputs(inputs) {
        return Ok(None);
    }
    let source = inputs.files.get(&inputs.entry_point).ok_or_else(|| {
        Error::domain(
            "INVALID_DOCUMENT",
            "The native entry point is not in this revision",
        )
    })?;
    Document::parse(source.as_bytes()).map(Some)
}

/// Collect `entry` together with all transitive linked `.cadpad` files and
/// referenced managed generator sidecars in `files`.
pub(crate) fn native_dependency_closure(
    entry: &str,
    files: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let mut visited = BTreeSet::new();
    let mut queue = vec![entry.to_owned()];
    while let Some(path) = queue.pop() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let Some(text) = files.get(&path) else {
            continue;
        };
        let Ok(document) = Document::parse(text.as_bytes()) else {
            continue;
        };
        for part in &document.parts {
            if let Some(link) = &part.link
                && !visited.contains(&link.path)
            {
                queue.push(link.path.clone());
            }
            for feature in &part.features {
                if let Some(source_path) = feature
                    .params
                    .get("source_path")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        feature
                            .params
                            .get("generator")
                            .and_then(|g| g.get("source_path"))
                            .and_then(Value::as_str)
                    })
                {
                    visited.insert(source_path.to_owned());
                }
            }
        }
    }
    visited
}

/// Bind project-relative links against immutable revision bytes. Each file
/// resolves its own parameters before its geometry enters the parent plan.
pub(crate) fn compile_entry(
    document: &Document,
    entry: &str,
    inputs: &Inputs,
) -> Result<super::doc::Compiled> {
    Resolver::default().compile(document, entry, inputs)
}

/// The actual bytes digest when the link pins another `digest`.
pub(crate) fn digest_pin_mismatch(link: &PartLink, bytes: &[u8]) -> Option<String> {
    let expected = link.digest.as_ref()?;
    let actual = crate::portable::bytes_hash(bytes);
    (&actual != expected).then_some(actual)
}

/// The linked file's bytes digest when the pinned `revision` names neither it
/// nor the linked document's digest.
pub(crate) fn revision_pin_mismatch(
    link: &PartLink,
    document_digest: &str,
    bytes: &[u8],
) -> Option<String> {
    let revision = link.revision.as_ref()?;
    let bytes_digest = crate::portable::bytes_hash(bytes);
    (revision != document_digest && revision != &bytes_digest).then_some(bytes_digest)
}

use super::doc::{MAX_DOCUMENT_BYTES, MAX_OCCURRENCES, MAX_PARTS, PartLink, Plan, PlanOccurrence};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default)]
struct Resolver {
    active: BTreeSet<String>,
    plans: BTreeMap<String, Arc<Plan>>,
    digests: BTreeMap<String, String>,
    bytes: usize,
}

fn assembly_error(message: impl Into<String>) -> Error {
    Error::domain("INVALID_DOCUMENT", message)
}

impl Resolver {
    fn validate_assets(&self, document: &Document, inputs: &Inputs) -> Result<()> {
        for (name, declaration) in &document.assets {
            let Some(expected) = &declaration.sha256 else {
                continue;
            };
            let Some(actual) = inputs
                .assets
                .get(name)
                .or_else(|| inputs.assets.get(&declaration.path))
            else {
                let imported = document.parts.iter().any(|part| {
                    part.features.iter().any(|feature| {
                        feature.kind == "step_import"
                            && feature.params.get("asset").and_then(Value::as_str)
                                == Some(name.as_str())
                    })
                });
                if imported {
                    return Err(Error::domain(
                        "MISSING_ASSET",
                        format!("Asset `{name}` is declared but missing from this revision"),
                    )
                    .with_details(json!({
                        "asset": name,
                        "path": declaration.path
                    })));
                }
                continue;
            };
            if actual != expected {
                return Err(Error::domain(
                    "ASSET_DIGEST_MISMATCH",
                    format!(
                        "Asset `{name}` changed since its digest was declared; re-import the asset"
                    ),
                )
                .with_details(json!({
                    "asset": name,
                    "path": declaration.path,
                    "expected_digest": expected,
                    "actual_digest": actual,
                    "safe_action": "reimport_asset"
                })));
            }
        }
        Ok(())
    }

    fn compile(
        &mut self,
        document: &Document,
        entry: &str,
        inputs: &Inputs,
    ) -> Result<super::doc::Compiled> {
        if !self.active.insert(entry.to_owned()) {
            return Err(Error::domain(
                "CYCLIC_REFERENCE",
                format!("Circular assembly link through `{entry}`"),
            ));
        }
        if self.active.len() > 16 {
            return Err(assembly_error("Assembly nesting exceeds 16 files"));
        }
        self.validate_assets(document, inputs)?;
        let mut links = BTreeMap::new();
        let mut groups = BTreeMap::new();
        for part in &document.parts {
            let Some(link) = &part.link else { continue };
            let text = inputs.files.get(&link.path).ok_or_else(|| {
                Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Missing linked model `{}` in `{entry}`", link.path),
                )
            })?;
            if let Some(actual) = digest_pin_mismatch(link, text.as_bytes()) {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    format!(
                        "Linked model `{}` changed since it was pinned in `{}`",
                        link.path, part.id
                    ),
                )
                .with_details(json!({
                    "part": part.id,
                    "link": link.path,
                    "expected_digest": link.digest,
                    "actual_digest": actual,
                    "safe_action": "relink"
                })));
            }
            if !self.plans.contains_key(&link.path) {
                self.bytes += text.len();
                if self.bytes > MAX_DOCUMENT_BYTES {
                    return Err(assembly_error("Linked documents exceed 8 MiB"));
                }
                let source = Document::parse(text.as_bytes())?;
                let compiled_source = self.compile(&source, &link.path, inputs)?;
                self.digests
                    .insert(link.path.clone(), compiled_source.digest.clone());
                self.plans
                    .insert(link.path.clone(), Arc::new(compiled_source.plan));
            }
            if let Some(revision) = &link.revision {
                let document_digest = self
                    .digests
                    .get(&link.path)
                    .map(String::as_str)
                    .unwrap_or_default();
                if let Some(bytes_digest) =
                    revision_pin_mismatch(link, document_digest, text.as_bytes())
                {
                    return Err(Error::domain(
                        "REVISION_CONFLICT",
                        format!(
                            "Linked model `{}` revision does not match `{revision}` in `{}`",
                            link.path, part.id
                        ),
                    )
                    .with_details(json!({
                        "part": part.id,
                        "link": link.path,
                        "expected_revision": revision,
                        "document_digest": document_digest,
                        "bytes_digest": bytes_digest,
                        "safe_action": "relink"
                    })));
                }
            }
            let plan = &self.plans[&link.path];
            if let Some(id) = &link.part {
                let selected = plan.parts.iter().find(|p| &p.id == id).ok_or_else(|| {
                    Error::domain(
                        "UNKNOWN_REFERENCE",
                        format!("No part `{id}` in `{}`", link.path),
                    )
                })?;
                links.insert(part.id.clone(), selected.clone());
            } else {
                if plan.occurrences.is_empty() {
                    return Err(assembly_error(format!("No occurrences in `{}`", link.path)));
                }
                groups.insert(part.id.clone(), plan.clone());
            }
        }
        let mut compiled = document.compile_with_links_and_sources(
            &links,
            &groups,
            &inputs.files,
            &inputs.assets,
        )?;
        if !groups.is_empty() {
            expand_groups(&mut compiled.plan, &groups, document)?;
            for (alias, plan) in groups {
                let poses=plan.occurrences.iter().map(|o|{
                    let (z,y,x)=orientation(o).to_euler(glam::EulerRot::ZYX);
                    json!({"id":o.id,"name":o.name,"position":o.position,"rotation":[x.to_degrees(),y.to_degrees(),z.to_degrees()]})
                }).collect();
                compiled.source_placements.insert(alias, poses);
            }
        }
        self.active.remove(entry);
        Ok(compiled)
    }
}

// OCCT applies X, then Y, then Z, after the named frame rotation.
fn orientation(o: &PlanOccurrence) -> glam::DQuat {
    let rotation = |angles: [f64; 3]| {
        let [x, y, z] = angles.map(f64::to_radians);
        glam::DQuat::from_euler(glam::EulerRot::ZYX, z, y, x)
    };
    rotation(o.rotation) * rotation(o.frame_rotation)
}

fn expand_groups(
    plan: &mut Plan,
    groups: &BTreeMap<String, Arc<Plan>>,
    document: &Document,
) -> Result<()> {
    let mut expanded = BTreeMap::new();
    plan.parts.retain(|p| !groups.contains_key(&p.id));
    for (alias, source) in groups {
        if plan.parts.len() + source.parts.len() > MAX_PARTS {
            return Err(assembly_error("Expanded assembly exceeds 256 parts"));
        }
        for p in &source.parts {
            let mut part = p.clone();
            part.id = format!("{alias}/{}", p.id);
            plan.parts.push(part);
        }
    }
    let placements = std::mem::take(&mut plan.occurrences);
    let group_ids = placements
        .iter()
        .filter(|o| groups.contains_key(&o.part))
        .map(|o| o.id.clone())
        .collect::<BTreeSet<_>>();
    for placement in placements {
        if placement
            .parent
            .as_ref()
            .is_some_and(|id| group_ids.contains(id))
        {
            return Err(assembly_error(
                "A whole-file placement cannot parent another occurrence",
            ));
        }
        let Some(source) = groups.get(&placement.part) else {
            plan.occurrences.push(placement);
            continue;
        };
        if placement.mirror.is_some() || placement.fastener.is_some() {
            return Err(assembly_error(
                "Apply mirrors and fastener metadata to individual components",
            ));
        }
        let base = placement.id.split('[').next().unwrap_or(&placement.id);
        let overrides = &document
            .occurrences
            .iter()
            .find(|o| o.id == base)
            .ok_or_else(|| assembly_error("Unknown assembly instance"))?
            .placements;
        for id in overrides.keys() {
            if !source.occurrences.iter().any(|o| &o.id == id) {
                return Err(Error::domain(
                    "UNKNOWN_REFERENCE",
                    format!("Placement `{base}` overrides missing component `{id}`"),
                ));
            }
        }
        let mut ids = Vec::new();
        let prefix = |id: &str| format!("{}/{id}", placement.id);
        let rotation = orientation(&placement);
        for child in &source.occurrences {
            if plan.occurrences.len() >= MAX_OCCURRENCES {
                return Err(assembly_error("Expanded assembly exceeds 1024 occurrences"));
            }
            let mut o = child.clone();
            if let Some(pose) = overrides.get(&child.id) {
                o.position = pose.position;
                o.rotation = pose.rotation;
                o.frame_rotation = [0.; 3];
            }
            o.id = prefix(&child.id);
            o.name = format!("{}/{}", placement.name, child.name);
            o.part = format!("{}/{}", placement.part, child.part);
            o.visible &= placement.visible;
            o.color = placement.color.or(child.color);
            if let Some(mates) = o.fastener.as_mut().and_then(|f| f.mates.as_mut()) {
                for id in mates {
                    *id = prefix(id);
                }
            }
            if let Some(parent) = &child.parent {
                o.parent = Some(prefix(parent));
            } else {
                o.parent = placement.parent.clone();
                o.position = (glam::DVec3::from(placement.position)
                    + rotation * glam::DVec3::from(o.position))
                .to_array();
                let (z, y, x) = (rotation * orientation(&o)).to_euler(glam::EulerRot::ZYX);
                o.rotation = [x, y, z].map(f64::to_degrees);
                o.frame_rotation = [0.; 3];
            }
            ids.push(o.id.clone());
            plan.occurrences.push(o);
        }
        expanded.insert(placement.id, ids);
    }
    if plan.occurrences.len() > MAX_OCCURRENCES {
        return Err(assembly_error("Expanded assembly exceeds 1024 occurrences"));
    }
    let mut names = BTreeSet::new();
    if plan.occurrences.iter().any(|o| !names.insert(&o.name)) {
        return Err(assembly_error(
            "Duplicate expanded occurrence name. Rename the assembly instance",
        ));
    }
    for output in &mut plan.outputs {
        output.occurrences = std::mem::take(&mut output.occurrences)
            .into_iter()
            .flat_map(|id| expanded.get(&id).cloned().unwrap_or_else(|| vec![id]))
            .collect();
    }
    Ok(())
}

/// The worker publishes occurrences only, so a part brought in by a whole-file
/// link that nothing places (hidden occurrences still place) is not sent to it.
/// `aliases` are the linking part ids that `expand_groups` prefixed onto those
/// parts. Parts of the entry document always stay, so their errors still show.
fn drop_unplaced_linked_parts<T>(plan: &mut Plan, aliases: &BTreeMap<String, T>) {
    let placed = plan
        .occurrences
        .iter()
        .map(|occurrence| occurrence.part.as_str())
        .collect::<BTreeSet<_>>();
    plan.parts.retain(|part| {
        placed.contains(part.id.as_str())
            || !part
                .id
                .split_once('/')
                .is_some_and(|(alias, _)| aliases.contains_key(alias))
    });
}

/// Compiled build parameters shared by every native worker request.
pub fn build_params(inputs: &Inputs) -> Result<Option<Value>> {
    let Some(mut document) = document_from_inputs(inputs)? else {
        return Ok(None);
    };
    apply_overrides(&mut document, &inputs.parameters)?;
    let compiled = compile_entry(&document, &inputs.entry_point, inputs)?;
    for part in &compiled.plan.parts {
        for feature in &part.features {
            if feature.kind != "step_import" {
                continue;
            }
            let Some(asset) = feature.params.get("asset").and_then(Value::as_str) else {
                continue;
            };
            if !inputs.assets.contains_key(asset) {
                return Err(Error::domain(
                    "MISSING_ASSET",
                    format!(
                        "Feature `{}` imports `{asset}`, which is not a managed asset in this revision",
                        feature.id
                    ),
                ));
            }
        }
    }
    let mut plan = compiled.plan;
    drop_unplaced_linked_parts(&mut plan, &compiled.source_placements);
    Ok(Some(json!({
        "plan": plan,
        "parameters": compiled.parameters,
        "document_digest": compiled.digest,
        "input_digest": crate::portable::fingerprint(inputs)?,
        "native": true,
    })))
}

/// Apply published parameter edits without rewriting the human-readable model.
pub fn apply_overrides(document: &mut Document, parameters: &Value) -> Result<()> {
    let Some(overrides) = parameters.as_object() else {
        if parameters.is_null() {
            return Ok(());
        }
        return Err(Error::domain(
            "INVALID_PARAMETER",
            "Published parameters must be an object",
        ));
    };
    for (name, override_value) in overrides {
        let Some(parameter) = document.parameters.get_mut(name) else {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                format!("Unknown published parameter `{name}`"),
            ));
        };
        let value = override_value
            .get("value")
            .and_then(Value::as_f64)
            .ok_or_else(|| {
                Error::domain(
                    "INVALID_PARAMETER",
                    format!("Parameter `{name}` needs a finite value"),
                )
            })?;
        if !value.is_finite() {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                format!("Parameter `{name}` must be finite"),
            ));
        }
        if let Some(unit) = override_value.get("unit").and_then(Value::as_str)
            && unit != parameter.unit
        {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                format!("Parameter `{name}` unit must be {}", parameter.unit),
            ));
        }
        parameter.value = Some(super::expr::ExprValue::Number(value));
        parameter.expression = None;
    }
    Ok(())
}

pub(crate) fn atomic_write(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().ok_or_else(|| {
        Error::domain("INVALID_REQUEST", "Native document has no parent directory")
    })?;
    std::fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".cadpad-native-{}.tmp", crate::id()));
    let result = (|| -> Result<()> {
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(bytes)?;
            // Flush the file before the rename so a power loss cannot leave a
            // renamed entry with unwritten contents.
            file.sync_all()?;
        }
        crate::platform::rename(&temporary, target)?;
        // Persist the directory entry where the filesystem supports it.
        #[cfg(unix)]
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

pub fn save(path: &Path, document: &Document) -> Result<()> {
    document.validate()?;
    atomic_write(path, &document.to_bytes()?)
}

pub fn save_inputs(path: &Path, inputs: &Inputs) -> Result<()> {
    let document = document_from_inputs(inputs)?
        .ok_or_else(|| Error::domain("INVALID_DOCUMENT", "The revision has no native document"))?;
    save(path, &document)
}

pub fn read(path: &Path) -> Result<Document> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(Error::domain(
            "INVALID_DOCUMENT",
            "Native models must be regular files",
        ));
    }
    if metadata.len() > super::doc::MAX_DOCUMENT_BYTES as u64 {
        return Err(Error::domain(
            "INVALID_DOCUMENT",
            "Native document is too large",
        ));
    }
    let bytes = std::fs::read(path)?;
    Document::parse(&bytes)
}

pub fn starter(name: &str) -> Document {
    let mut document = Document::blank(name);
    document.parts.push(super::doc::Part {
        link: None,
        id: "part:body".into(),
        name: "body".into(),
        material: None,
        color: None,
        features: vec![super::doc::Feature {
            id: "feat:base".into(),
            kind: "box".into(),
            operation: None,
            suppressed: false,
            params: std::collections::BTreeMap::from([("size".into(), json!([100.0, 60.0, 5.0]))]),
        }],
        references: vec![],
        parameter_overrides: std::collections::BTreeMap::new(),
    });
    document.occurrences.push(super::doc::Occurrence {
        placements: Default::default(),
        id: "occ:body".into(),
        name: "body".into(),
        part: "part:body".into(),
        parent: None,
        frame: None,
        pattern: None,
        mirror: None,
        position: vec![],
        rotation: vec![],
        visible: true,
        color: None,
        fastener: None,
    });
    document.outputs.push(super::doc::Output {
        id: "out:main".into(),
        occurrences: vec!["occ:body".into()],
        formats: vec!["step".into(), "stl".into()],
    });
    document
}

/// Flatten STEPCAF hierarchy JSON into occurrence stubs (name + translation).
/// Used when expanding an imported assembly into editable instances (L01).
pub fn occurrence_stubs_from_hierarchy(hierarchy: &Value) -> Vec<Value> {
    let mut stubs = Vec::new();
    fn walk(node: &Value, parent_offset: [f64; 3], stubs: &mut Vec<Value>) {
        let name = node
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("part")
            .to_string();
        let location = node
            .get("location")
            .and_then(Value::as_array)
            .map(|values| {
                [
                    values.first().and_then(Value::as_f64).unwrap_or(0.0),
                    values.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                    values.get(2).and_then(Value::as_f64).unwrap_or(0.0),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        let offset = [
            parent_offset[0] + location[0],
            parent_offset[1] + location[1],
            parent_offset[2] + location[2],
        ];
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                walk(child, offset, stubs);
            }
            return;
        }
        if node.get("kind").and_then(Value::as_str) == Some("solid")
            || node.get("valid").and_then(Value::as_bool) == Some(true)
            || node.get("children").is_none()
        {
            stubs.push(json!({
                "name": name,
                "position": offset,
                "kind": node.get("kind").cloned().unwrap_or(json!("solid")),
            }));
        }
    }
    match hierarchy {
        Value::Array(roots) => {
            for root in roots {
                walk(root, [0.0, 0.0, 0.0], &mut stubs);
            }
        }
        Value::Object(_) => walk(hierarchy, [0.0, 0.0, 0.0], &mut stubs),
        _ => {}
    }
    stubs
}

pub fn starter_inputs(name: &str) -> Result<Inputs> {
    let document = starter(name);
    let compiled = document.compile()?;
    let source = String::from_utf8(document.to_bytes()?).expect("native document is UTF-8");
    let mut inputs = Inputs {
        entry_point: "model.cadpad".into(),
        ..Inputs::default()
    };
    inputs.files.clear();
    inputs.files.insert("model.cadpad".into(), source);
    inputs.parameters = serde_json::to_value(compiled.parameters)?;
    inputs.dependencies = std::collections::BTreeMap::from([
        ("cadpad-native".to_string(), "1".to_string()),
        ("cadpad-kernel".to_string(), "0.1".to_string()),
    ]);
    crate::portable::validate_inputs(&inputs)?;
    Ok(inputs)
}

/// Whether these are the inputs of a new project that nobody has edited yet.
pub(crate) fn is_untouched_starter(inputs: &Inputs) -> bool {
    // A starter is about a kilobyte; do not parse real models here.
    const MAX_BYTES: usize = 4096;
    let Some(source) = inputs.files.get("model.cadpad") else {
        return false;
    };
    inputs.files.len() == 1
        && source.len() <= MAX_BYTES
        && Document::parse(source.as_bytes())
            .and_then(|document| starter_inputs(&document.name))
            .is_ok_and(|starter| starter == *inputs)
}

pub fn create(directory: &Path, name: &str) -> Result<(PathBuf, Document)> {
    let document = starter(name);
    let slug = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let slug = if slug.is_empty() {
        "model".into()
    } else {
        slug
    };
    let path = directory.join(format!("{slug}.{EXTENSION}"));
    save(&path, &document)?;
    Ok((path, document))
}

/// Read every native entry without executing it. Bad files are reported as
/// diagnostics rather than replacing an existing model with an empty view.
pub fn discover(directory: &Path) -> Result<Index> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    let mut read_only = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(current) = stack.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "assets" | "revisions" | "node_modules" | "__pycache__"
                )
            {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if path.strip_prefix(&root).unwrap().components().count() <= 8 {
                    stack.push(path);
                }
                continue;
            }
            if !kind.is_file() || !is_native_path(&name) {
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let entry = match read(&path) {
                Ok(document) => Entry {
                    path: relative,
                    title: document.name.clone(),
                    parts: document.parts.len(),
                    features: document.parts.iter().map(|part| part.features.len()).sum(),
                    parameters: document.parameters.len(),
                    digest: document.digest().unwrap_or_default(),
                    diagnostic: None,
                },
                Err(error) => {
                    // A newer file opens read-only with its bytes intact
                    // instead of being reported as damaged.
                    if error.code() == "UNSUPPORTED_DOCUMENT_VERSION"
                        && let Ok(bytes) = std::fs::read(&path)
                        && let Ok(super::doc::OpenDocument::ReadOnly(view)) =
                            super::doc::open_document(&bytes)
                    {
                        read_only.push(ReadOnlyEntry {
                            path: relative.clone(),
                            version: view.version,
                            supported: view.supported,
                            name: view.name.clone(),
                            message: view.message.clone(),
                        });
                    }
                    Entry {
                        path: relative,
                        title: name
                            .trim_end_matches(EXTENSION)
                            .trim_end_matches('.')
                            .into(),
                        parts: 0,
                        features: 0,
                        parameters: 0,
                        digest: String::new(),
                        diagnostic: Some(error.to_string()),
                    }
                }
            };
            files.push(entry);
            if files.len() > MAX_ENTRIES {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    format!("A project may contain at most {MAX_ENTRIES} native models"),
                ));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    read_only.sort_by(|a, b| a.path.cmp(&b.path));
    read_only.dedup_by(|a, b| a.path == b.path);
    Ok(Index {
        files,
        directory: root.to_string_lossy().into_owned(),
        read_only,
    })
}

/// Build a pristine revision input from one native file on disk.
pub fn read_file_inputs(path: &Path) -> Result<Inputs> {
    read_file_inputs_with_blobs(path).map(|(inputs, _)| inputs)
}

/// Nearest folder at or above `directory` that holds a project manifest, or
/// `directory` itself when the model is not part of a project.
fn project_root(directory: &Path) -> &Path {
    directory
        .ancestors()
        .find(|folder| folder.join(crate::cadpack::PROJECT_MANIFEST_PATH).is_file())
        .unwrap_or(directory)
}

/// Include managed generator sidecars in the revision inputs so their bytes are
/// captured, digested and archived with the model. Discovery still never
/// executes them. Missing or changed bytes stay out of the map (or fail digest
/// verification at compile), so nothing runs unverified.
///
/// The store belongs to the project, which may be a parent of `directory` when
/// a nested model is opened directly. A store beside the model is still read.
pub(crate) fn collect_generator_sources(
    documents: &[Document],
    directory: &Path,
    files: &mut std::collections::BTreeMap<String, String>,
) -> Result<()> {
    let digests = super::store::referenced_digests(documents);
    if digests.is_empty() {
        return Ok(());
    }
    let root = project_root(directory);
    let project = super::store::ManagedStore::open(root)?;
    let local = super::store::ManagedStore::open(directory)?;
    for digest in digests {
        let path = super::generator::managed_path(&digest);
        if files.contains_key(&path) {
            continue;
        }
        let store = if project.contains(&digest) { &project } else { &local };
        match store.read(&digest) {
            Ok(text) => {
                files.insert(path, text);
            }
            // Missing or changed bytes stay out of the revision: compile fails
            // closed with the digest mismatch instead of running new code.
            Err(error)
                if matches!(
                    error.code(),
                    "GENERATOR_SOURCE_MISSING" | "SOURCE_DIGEST_MISMATCH"
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn read_file_inputs_with_blobs(
    path: &Path,
) -> Result<(Inputs, std::collections::BTreeMap<String, Vec<u8>>)> {
    let root = path
        .parent()
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Native document has no parent directory"))?
        .canonicalize()?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Native entry name must be UTF-8"))?
        .to_string();
    if !is_native_path(&name) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Choose a .cadpad model inside the project folder",
        ));
    }
    let path = root.join(&name);
    let source = std::fs::read_to_string(&path)?;
    let document = Document::parse(source.as_bytes())?;
    let mut inputs = Inputs {
        entry_point: name.clone(),
        ..Inputs::default()
    };
    // Inputs::default() seeds a Python starter; native revisions must not keep it.
    inputs.files.clear();
    inputs.files.insert(name, source);
    // Capture siblings for browsing and revision-scoped part links.
    let index = discover(&root)?;
    let mut documents = vec![document.clone()];
    for entry in index.files {
        let own = path.strip_prefix(&root).unwrap().to_string_lossy();
        if entry.path == own.replace('\\', "/") {
            continue;
        }
        if let Ok(bytes) = std::fs::read(root.join(&entry.path))
            && let Ok(text) = String::from_utf8(bytes)
            && text.len() <= super::doc::MAX_DOCUMENT_BYTES
        {
            if let Ok(parsed) = Document::parse(text.as_bytes()) {
                documents.push(parsed);
            }
            inputs.files.insert(entry.path, text);
        }
    }
    // Managed sidecars are captured before the entry compiles so generator
    // digests resolve against revision bytes.
    collect_generator_sources(&documents, &root, &mut inputs.files)?;
    let compiled = document.compile_with_sources(&inputs.files)?;
    inputs.parameters = serde_json::to_value(compiled.parameters)?;
    inputs.dependencies = std::collections::BTreeMap::from([
        ("cadpad-native".to_string(), "1".to_string()),
        ("cadpad-kernel".to_string(), "0.1".to_string()),
    ]);
    let mut blobs = std::collections::BTreeMap::new();
    let assets_root = root.join("assets");
    if assets_root.is_dir() {
        let mut stack = vec![assets_root.canonicalize()?];
        while let Some(directory) = stack.pop() {
            for entry in std::fs::read_dir(&directory)?.flatten() {
                let kind = entry.file_type()?;
                if kind.is_symlink() {
                    continue;
                }
                if kind.is_dir() {
                    stack.push(entry.path());
                    continue;
                }
                if !kind.is_file() {
                    continue;
                }
                let relative = entry
                    .path()
                    .strip_prefix(&root)
                    .unwrap()
                    .strip_prefix("assets")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                crate::portable::relative(&relative)?;
                let metadata = entry.metadata()?;
                if metadata.len() > crate::portable::ASSET_LIMIT as u64 {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        format!("Asset `{relative}` exceeds the managed asset limit"),
                    ));
                }
                let bytes = std::fs::read(entry.path())?;
                let digest = crate::portable::bytes_hash(&bytes);
                inputs.assets.insert(relative.clone(), digest.clone());
                blobs.insert(digest, bytes);
            }
        }
    }
    crate::portable::validate_inputs(&inputs)?;
    Ok((inputs, blobs))
}

/// True when this path is a native document the current app can open.
pub fn recognizes(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    value.get("schema").and_then(Value::as_str) == Some(SCHEMA)
        && value.get("version").and_then(Value::as_u64) == Some(VERSION as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creates_saves_discovers_and_reopens_a_native_project() {
        let temp = tempfile::tempdir().unwrap();
        let (path, document) = create(temp.path(), "Mounting Plate").unwrap();
        assert!(path.ends_with("mounting-plate.cadpad"));
        let index = discover(temp.path()).unwrap();
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].title, "Mounting Plate");
        assert_eq!(index.files[0].parts, 1);
        assert_eq!(index.files[0].digest, document.digest().unwrap());
        let reopened = read(&path).unwrap();
        assert_eq!(reopened, document);
        reopened.compile().unwrap();
    }

    #[test]
    fn a_bad_entry_is_a_diagnostic_not_an_empty_replacement() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("broken.cadpad"), b"{not json").unwrap();
        let index = discover(temp.path()).unwrap();
        assert_eq!(index.files.len(), 1);
        assert!(index.files[0].diagnostic.is_some());
        assert_eq!(index.files[0].parts, 0);
    }

    #[test]
    fn native_file_inputs_do_not_retain_the_python_starter() {
        let temp = tempfile::tempdir().unwrap();
        let document = starter("Plate");
        let path = temp.path().join("plate.cadpad");
        save(&path, &document).unwrap();
        let inputs = read_file_inputs(&path).unwrap();
        assert_eq!(inputs.entry_point, "plate.cadpad");
        assert!(inputs.files.keys().all(|path| is_native_path(path)));
        assert!(!inputs.files.contains_key("model.py"));
    }

    #[test]
    fn interrupted_and_read_only_saves_preserve_the_previous_document() {
        let temp = tempfile::tempdir().unwrap();
        let (path, document) = create(temp.path(), "Recoverable").unwrap();
        let original = std::fs::read(&path).unwrap();
        // A crash before the rename leaves only a dot-prefixed staging file:
        // discovery ignores it and the committed target still parses.
        let stale = temp.path().join(".cadpad-native-interrupted.tmp");
        std::fs::write(&stale, b"{truncated").unwrap();
        assert_eq!(read(&path).unwrap(), document);
        assert_eq!(discover(temp.path()).unwrap().files.len(), 1);
        save(&path, &document).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);

        // Read-only media rejects the write without changing the model.
        let mut permissions = std::fs::metadata(temp.path()).unwrap().permissions();
        let readonly = permissions.clone();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o555);
        }
        std::fs::set_permissions(temp.path(), permissions).unwrap();
        let result = save(&path, &document);
        #[cfg(unix)]
        {
            assert!(result.is_err());
            std::fs::set_permissions(temp.path(), readonly).unwrap();
        }
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(read(&path).unwrap(), document);
    }

    #[test]
    fn moved_projects_and_concurrent_windows_reopen_the_same_document() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        std::fs::create_dir_all(&first).unwrap();
        let (path, document) = create(&first, "Portable").unwrap();
        let moved = temp.path().join("moved");
        std::fs::rename(&first, &moved).unwrap();
        let moved_path = moved.join(path.file_name().unwrap());
        assert_eq!(read(&moved_path).unwrap(), document);
        let index = discover(&moved).unwrap();
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].title, "Portable");
        let inputs = read_file_inputs(&moved_path).unwrap();
        assert_eq!(inputs.entry_point, "portable.cadpad");

        // Two app windows saving the same model race only on whole-file
        // replacement; every observed file is a complete document.
        let target = moved_path.clone();
        let writers = (0..4)
            .map(|index| {
                let target = target.clone();
                let mut next = document.clone();
                next.name = format!("Portable {index}");
                std::thread::spawn(move || save(&target, &next).unwrap())
            })
            .collect::<Vec<_>>();
        for writer in writers {
            writer.join().unwrap();
        }
        let reopened = read(&target).unwrap();
        assert!(reopened.name.starts_with("Portable "));
        reopened.compile().unwrap();
    }

    #[test]
    fn oversized_native_assets_are_rejected_before_they_are_read() {
        let temp = tempfile::tempdir().unwrap();
        let (path, _) = create(temp.path(), "Assets").unwrap();
        std::fs::create_dir_all(temp.path().join("assets")).unwrap();
        let huge = temp.path().join("assets/huge.step");
        let file = std::fs::File::create(&huge).unwrap();
        file.set_len(crate::portable::ASSET_LIMIT as u64 + 1)
            .unwrap();
        drop(file);
        let error = read_file_inputs(&path).unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
        assert!(
            error
                .to_string()
                .contains("exceeds the managed asset limit")
        );
        assert_eq!(read(&path).unwrap().name, "Assets");
    }

    #[test]
    fn a_folder_backup_restores_the_last_compatible_native_document() {
        let temp = tempfile::tempdir().unwrap();
        let (path, original) = create(temp.path(), "Backed up").unwrap();
        let backup = temp.path().join("backup.cadpad");
        std::fs::copy(&path, &backup).unwrap();
        let mut changed = original.clone();
        changed.name = "Changed in place".into();
        save(&path, &changed).unwrap();
        assert_eq!(read(&path).unwrap().name, "Changed in place");
        std::fs::copy(&backup, &path).unwrap();
        let restored = read(&path).unwrap();
        assert_eq!(restored, original);
        assert_eq!(restored.digest().unwrap(), original.digest().unwrap());
        restored.compile().unwrap();
    }

    #[test]
    fn occurrence_stubs_flatten_named_hierarchy_with_offsets() {
        let hierarchy = json!([
            {"name":"plate","kind":"solid","valid":true},
            {"name":"fixture","kind":"assembly","children":[
                {"name":"pin","kind":"solid","valid":true,"location":[20.0,10.0,4.0]}
            ]}
        ]);
        let stubs = occurrence_stubs_from_hierarchy(&hierarchy);
        assert_eq!(stubs.len(), 2);
        assert_eq!(stubs[0]["name"], "plate");
        assert_eq!(stubs[0]["position"], json!([0.0, 0.0, 0.0]));
        assert_eq!(stubs[1]["name"], "pin");
        assert_eq!(stubs[1]["position"], json!([20.0, 10.0, 4.0]));
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn a_future_document_opens_read_only_with_its_bytes_intact() {
        use super::super::doc::{VersionSupport, open_document, version_report};
        let temp = tempfile::tempdir().unwrap();
        let (path, original) = create(temp.path(), "Future").unwrap();
        let mut future = serde_json::to_value(&original).unwrap();
        future["version"] = serde_json::json!(7);
        future["name"] = serde_json::json!("Saved by a newer Cadpad");
        let future_bytes = serde_json::to_vec_pretty(&future).unwrap();
        std::fs::write(&path, &future_bytes).unwrap();
        // The read-only view keeps the original bytes and never upgrades them.
        let view = open_document(&future_bytes).unwrap();
        assert!(!view.is_editable());
        assert!(view.document().is_none());
        let read_only = view.read_only().unwrap();
        assert_eq!(read_only.version, 7);
        assert_eq!(read_only.supported, super::super::doc::VERSION);
        assert!(read_only.read_only);
        assert_eq!(read_only.name.as_deref(), Some("Saved by a newer Cadpad"));
        assert_eq!(read_only.bytes(), future_bytes.as_slice());
        // Discovery lists it as read-only alongside the untouched file.
        let index = discover(temp.path()).unwrap();
        assert_eq!(index.read_only.len(), 1);
        assert_eq!(index.read_only[0].path, "future.cadpad");
        assert_eq!(index.read_only[0].version, 7);
        assert_eq!(std::fs::read(&path).unwrap(), future_bytes);
        // Older and current files open editable; version negotiation is per
        // component so a future document never forces an API upgrade.
        let current = open_document(&original.to_bytes().unwrap()).unwrap();
        assert!(current.is_editable());
        let report = version_report(1, 1, 1, crate::native::PROTOCOL);
        assert!(
            report
                .iter()
                .all(|verdict| verdict.support == VersionSupport::Current)
        );
        assert!(!report.iter().any(|verdict| verdict.read_only));
        let mixed = version_report(7, 1, 1, "cadpad-native-9");
        assert_eq!(mixed[0].support, VersionSupport::Future);
        assert!(mixed[0].read_only);
        assert_eq!(mixed[1].support, VersionSupport::Current);
        assert_eq!(mixed[3].support, VersionSupport::Future);
        assert_eq!(
            super::super::doc::document_version(0).support,
            VersionSupport::Older
        );
    }

    #[test]
    fn step_import_asset_digest_is_checked_and_part_of_the_part_key() {
        let mut value = json!({
            "schema": "cadpad.native/1", "version": 1, "name": "Imported", "units": "mm",
            "assets": {"part.step": {"path": "part.step", "kind": "step"}},
            "parts": [{"id":"part:imported","name":"imported","features":[
                {"id":"feat:import","kind":"step_import","params":{"asset":"part.step"}}
            ]}],
            "occurrences": [{"id":"occ:imported","name":"imported","part":"part:imported"}],
            "outputs": [{"id":"out:imported","occurrences":["occ:imported"]}]
        });
        let first = crate::portable::bytes_hash(b"first step bytes");
        let second = crate::portable::bytes_hash(b"second step bytes");
        let document = Document::from_value(value.clone()).unwrap();
        let mut inputs = Inputs {
            entry_point: "model.cadpad".into(),
            ..Inputs::default()
        };
        inputs.files.clear();
        inputs.files.insert(
            "model.cadpad".into(),
            String::from_utf8(document.to_bytes().unwrap()).unwrap(),
        );
        inputs.assets.insert("part.step".into(), first.clone());
        let key_for = |compiled: &super::super::doc::Compiled| {
            compiled
                .plan
                .parts
                .iter()
                .find(|part| part.id == "part:imported")
                .unwrap()
                .key
                .clone()
        };
        let first_compiled = compile_entry(&document, "model.cadpad", &inputs).unwrap();
        let first_key = key_for(&first_compiled);

        inputs.assets.insert("part.step".into(), second.clone());
        let second_compiled = compile_entry(&document, "model.cadpad", &inputs).unwrap();
        assert_ne!(
            key_for(&second_compiled),
            first_key,
            "changed asset bytes must change the imported part key"
        );

        value["assets"]["part.step"]["sha256"] = json!(first);
        let pinned = Document::from_value(value).unwrap();
        let error = compile_entry(&pinned, "model.cadpad", &inputs).unwrap_err();
        assert_eq!(error.code(), "ASSET_DIGEST_MISMATCH");
        let Error::Domain { details, .. } = &error else {
            panic!("expected domain error: {error}");
        };
        assert_eq!(details["asset"], "part.step");
        assert_eq!(details["expected_digest"], json!(first));
        assert_eq!(details["actual_digest"], json!(second));
        inputs.assets.insert("part.step".into(), first);
        compile_entry(&pinned, "model.cadpad", &inputs).unwrap();
    }

    #[test]
    fn a_newer_document_is_never_opened_or_overwritten_by_an_older_app() {
        let temp = tempfile::tempdir().unwrap();
        let (path, original) = create(temp.path(), "Downgrade").unwrap();
        let backup = temp.path().join("downgrade-backup.cadpad");
        std::fs::copy(&path, &backup).unwrap();
        let mut future = serde_json::to_value(&original).unwrap();
        future["version"] = serde_json::json!(99);
        let future_bytes = serde_json::to_vec_pretty(&future).unwrap();
        std::fs::write(&path, &future_bytes).unwrap();
        let error = read(&path).unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_DOCUMENT_VERSION");
        assert!(!recognizes(&future_bytes));
        let index = discover(temp.path()).unwrap();
        assert!(
            index
                .files
                .iter()
                .any(|entry| entry.path == "downgrade.cadpad" && entry.diagnostic.is_some())
        );
        // Discovery is a read-only diagnostic; the newer file is untouched.
        assert_eq!(std::fs::read(&path).unwrap(), future_bytes);
        std::fs::copy(&backup, &path).unwrap();
        let restored = read(&path).unwrap();
        assert_eq!(restored, original);
        restored.compile().unwrap();
    }
}
