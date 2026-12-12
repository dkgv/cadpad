//! Which project Python wrote an STL, recorded when Cadpad saves the file.
//!
//! The generated view that displays an STL only names the mesh. The producer
//! is the `show()` site of the part that was exported. Nothing is inferred
//! from the file name.
use crate::{Result, portable};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MeshProducer {
    /// Project Python file that published the part.
    pub file: String,
    /// Line of that part's `show()` call.
    pub line: u64,
    /// Published part name. This is not derived from the STL file name.
    pub builder: String,
}

#[derive(Default, Serialize, Deserialize)]
struct MeshSources {
    #[serde(default)]
    files: BTreeMap<String, MeshProducer>,
}

fn store_dir(directory: &Path) -> Result<std::path::PathBuf> {
    let root = directory.canonicalize()?;
    let dir = portable::checked_path(&root, ".cadpad")?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub(crate) fn record(directory: &Path, stl_path: &str, producer: &MeshProducer) -> Result<()> {
    let dir = store_dir(directory)?;
    let mut sources = load(&dir);
    sources
        .files
        .insert(stl_path.replace('\\', "/"), producer.clone());
    let bytes = serde_json::to_vec_pretty(&sources)?;
    portable::atomic_write(&dir, "mesh-sources.json", &bytes)
}

pub(crate) fn lookup(directory: &Path, stl_path: &str) -> Option<MeshProducer> {
    let root = directory.canonicalize().ok()?;
    let dir = portable::checked_path(&root, ".cadpad").ok()?;
    load(&dir).files.get(&stl_path.replace('\\', "/")).cloned()
}

/// A producer Cadpad can stand behind: a project Python `show()`, not the
/// generated view that only imports an STL.
pub(crate) fn producer_from_part(part: &serde_json::Value) -> Option<MeshProducer> {
    let file = part["source"]["file"].as_str()?;
    if !file.ends_with(".py") {
        return None;
    }
    let name = Path::new(file).file_name()?.to_str()?;
    if name.starts_with("cadpad_view") || name.starts_with("cadpad_entry") {
        return None;
    }
    let line = part["source"]["line"].as_u64()?;
    let builder = part["name"].as_str().filter(|name| !name.is_empty())?;
    Some(MeshProducer {
        file: file.replace('\\', "/"),
        line,
        builder: builder.to_string(),
    })
}

/// The producer to record for one STL export. An omitted instance is the
/// assembly: record a producer only when exactly one part has one.
pub(crate) fn producer_for_export(
    parts: &[serde_json::Value],
    instance_id: Option<&str>,
) -> Option<MeshProducer> {
    if let Some(id) = instance_id {
        return parts
            .iter()
            .find(|part| part["instance_id"].as_str() == Some(id))
            .and_then(producer_from_part);
    }
    let mut found = None;
    for part in parts {
        if let Some(producer) = producer_from_part(part) {
            if found.is_some() {
                return None;
            }
            found = Some(producer);
        }
    }
    found
}

fn load(dir: &Path) -> MeshSources {
    let path = dir.join("mesh-sources.json");
    let Ok(bytes) = fs::read(&path) else {
        return MeshSources::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_python_show_site_is_recorded_and_a_generated_view_is_not() {
        let directory = tempfile::tempdir().unwrap();
        let producer = MeshProducer {
            file: "parts/knobs.py".into(),
            line: 40,
            builder: "knob".into(),
        };
        record(directory.path(), "exports/knob.stl", &producer).unwrap();
        assert_eq!(
            lookup(directory.path(), "exports/knob.stl").as_ref(),
            Some(&producer)
        );
        assert!(lookup(directory.path(), "exports/other.stl").is_none());
        assert!(
            producer_from_part(&json!({
                "name": "knob",
                "source": {"file": "parts/knobs.py", "line": 40}
            }))
            .is_some()
        );
        assert!(
            producer_from_part(&json!({
                "name": "model",
                "source": {"file": "cadpad_view_3.py", "line": 1}
            }))
            .is_none()
        );
        assert!(
            producer_from_part(&json!({
                "name": "model",
                "source": {"file": "knob_before_round.stl", "line": 1}
            }))
            .is_none()
        );
    }

    #[test]
    fn an_assembly_export_records_a_producer_only_when_one_part_has_one() {
        let parts = [
            json!({"instance_id":"knob","name":"knob","source":{"file":"parts/knobs.py","line":40}}),
            json!({"instance_id":"washer","name":"washer","source":{"file":"washer.stl","line":1}}),
        ];
        let knob = producer_for_export(&parts, Some("knob")).unwrap();
        assert_eq!(knob.builder, "knob");
        assert!(producer_for_export(&parts, Some("washer")).is_none());
        assert_eq!(
            producer_for_export(&parts, None)
                .as_ref()
                .map(|p| p.builder.as_str()),
            Some("knob")
        );
        let two = [
            parts[0].clone(),
            json!({"instance_id":"cap","name":"cap","source":{"file":"parts/caps.py","line":8}}),
        ];
        assert!(producer_for_export(&two, None).is_none());
    }
}
