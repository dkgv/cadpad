//! Which project Python wrote an STL, recorded when Cadpad saves the file.
//!
//! The generated view that displays an STL only names the mesh. The producer
//! is the `show()` site of the part that was exported. Nothing is inferred
//! from the file name.
use crate::{Error, Result, portable};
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
    /// Project path to content hash of each Python file the builder used at export.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, String>,
    /// Content hash of the exact STL bytes Cadpad saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stl_digest: Option<String>,
    /// Export time in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at_ms: Option<u64>,
    /// Entry point of the build that exported the part. It is a generated
    /// adapter when the part came from a builder picked in the project browser;
    /// the adapter's text is among `sources`. Reconciliation rebuilds with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_point: Option<String>,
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
        sources: BTreeMap::new(),
        stl_digest: None,
        exported_at_ms: None,
        entry_point: None,
    })
}

/// The builder's source texts for one export: the files the worker reported in
/// `source_dependencies`, or every `.py` file for revisions built before it.
pub(crate) fn dependency_texts(
    files: &BTreeMap<String, String>,
    model: &serde_json::Value,
) -> BTreeMap<String, String> {
    let listed = model["source_dependencies"].as_array().map(|paths| {
        paths
            .iter()
            .filter_map(|path| path.as_str())
            .collect::<Vec<_>>()
    });
    files
        .iter()
        .filter(|(path, _)| match &listed {
            Some(listed) => listed.contains(&path.as_str()),
            None => path.ends_with(".py"),
        })
        .map(|(path, text)| (path.clone(), text.clone()))
        .collect()
}

/// Record the producer of a freshly saved STL together with the exact sources
/// and STL bytes of this export. Sources are retained content-addressed.
pub(crate) fn record_export(
    directory: &Path,
    stl_path: &str,
    producer: &MeshProducer,
    texts: &BTreeMap<String, String>,
) -> Result<()> {
    let root = directory.canonicalize()?;
    let mut producer = producer.clone();
    producer.sources.clear();
    for (path, text) in texts {
        let hash = portable::bytes_hash(text.as_bytes());
        retain_source(&root, &hash, text.as_bytes())?;
        producer.sources.insert(path.clone(), hash);
    }
    let saved = fs::read(portable::checked_path(&root, stl_path)?)?;
    producer.stl_digest = Some(portable::bytes_hash(&saved));
    producer.exported_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as u64);
    record(&root, stl_path, &producer)
}

/// Retain source texts content-addressed. Returns path to hash.
pub(crate) fn retain_texts(
    root: &Path,
    texts: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    for (path, text) in texts {
        let hash = portable::bytes_hash(text.as_bytes());
        retain_source(root, &hash, text.as_bytes())?;
        hashes.insert(path.clone(), hash);
    }
    Ok(hashes)
}

fn retain_source(root: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    if portable::bytes_hash(bytes) != hash || !portable::valid_hash(hash) {
        return Err(Error::domain("INVALID_REQUEST", "Source hash mismatch"));
    }
    let relative = format!(".cadpad/sources/{hash}");
    let stored = portable::checked_path(root, &relative)?;
    if fs::read(&stored).is_ok_and(|existing| portable::bytes_hash(&existing) == hash) {
        return Ok(());
    }
    portable::atomic_write(root, &relative, bytes)
}

/// The retained texts of the sources this STL's builder used at export time,
/// verified by hash. Any missing or corrupt file is an error.
pub(crate) fn snapshot_sources(
    directory: &Path,
    producer: &MeshProducer,
) -> Result<BTreeMap<String, String>> {
    let root = directory.canonicalize()?;
    let mut texts = BTreeMap::new();
    for (path, hash) in &producer.sources {
        let missing = || {
            Error::domain(
                "NOT_FOUND",
                format!("The retained source snapshot of {path} is missing"),
            )
        };
        if !portable::valid_hash(hash) {
            return Err(missing());
        }
        let stored = portable::checked_path(&root, &format!(".cadpad/sources/{hash}"))?;
        let bytes = fs::read(stored).map_err(|_| missing())?;
        if portable::bytes_hash(&bytes) != *hash {
            return Err(missing());
        }
        texts.insert(
            path.clone(),
            String::from_utf8(bytes).map_err(|_| missing())?,
        );
    }
    Ok(texts)
}

/// Snapshot paths whose file on disk now differs from the export. A deleted
/// or unreadable file counts as changed.
pub(crate) fn changed_sources(directory: &Path, producer: &MeshProducer) -> Result<Vec<String>> {
    let root = directory.canonicalize()?;
    Ok(producer
        .sources
        .iter()
        .filter(|(path, hash)| {
            portable::checked_path(&root, path)
                .ok()
                .and_then(|file| fs::read(file).ok())
                .is_none_or(|bytes| portable::bytes_hash(&bytes) != **hash)
        })
        .map(|(path, _)| path.clone())
        .collect())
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
            sources: BTreeMap::new(),
            stl_digest: None,
            exported_at_ms: None,
            entry_point: None,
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

    fn knob() -> MeshProducer {
        producer_from_part(&json!({
            "name": "knob",
            "source": {"file": "parts/knobs.py", "line": 40}
        }))
        .unwrap()
    }

    #[test]
    fn an_export_snapshots_its_sources_and_detects_later_changes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("parts")).unwrap();
        fs::write(root.join("parts/knobs.py"), "KNOB = 1\n").unwrap();
        fs::write(root.join("model.py"), "import parts.knobs\n").unwrap();
        fs::write(root.join("knob.stl"), b"solid knob").unwrap();
        let files = BTreeMap::from([
            ("model.py".to_string(), "import parts.knobs\n".to_string()),
            ("parts/knobs.py".to_string(), "KNOB = 1\n".to_string()),
            ("notes.py".to_string(), "unused\n".to_string()),
        ]);
        let model = json!({"source_dependencies": ["model.py", "parts/knobs.py"]});
        let texts = dependency_texts(&files, &model);
        assert_eq!(texts.len(), 2);
        // Older revisions without the list fall back to every Python file.
        assert_eq!(dependency_texts(&files, &json!({})).len(), 3);

        record_export(root, "knob.stl", &knob(), &texts).unwrap();
        let producer = lookup(root, "knob.stl").unwrap();
        assert_eq!(producer.sources.len(), 2);
        assert_eq!(
            producer.stl_digest.as_deref(),
            Some(portable::bytes_hash(b"solid knob").as_str())
        );
        assert!(producer.exported_at_ms.is_some());
        let hash = &producer.sources["parts/knobs.py"];
        assert_eq!(
            fs::read_to_string(root.join(".cadpad/sources").join(hash)).unwrap(),
            "KNOB = 1\n"
        );
        assert!(changed_sources(root, &producer).unwrap().is_empty());

        fs::write(root.join("parts/knobs.py"), "KNOB = 2\n").unwrap();
        assert_eq!(
            changed_sources(root, &producer).unwrap(),
            vec!["parts/knobs.py".to_string()]
        );
        assert_eq!(
            snapshot_sources(root, &producer).unwrap()["parts/knobs.py"],
            "KNOB = 1\n"
        );
        fs::remove_file(root.join("model.py")).unwrap();
        assert_eq!(changed_sources(root, &producer).unwrap().len(), 2);
        fs::remove_file(root.join(".cadpad/sources").join(hash)).unwrap();
        assert!(snapshot_sources(root, &producer).is_err());
    }

    #[test]
    fn an_old_format_record_still_loads() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir_all(directory.path().join(".cadpad")).unwrap();
        fs::write(
            directory.path().join(".cadpad/mesh-sources.json"),
            br#"{"files":{"knob.stl":{"file":"parts/knobs.py","line":40,"builder":"knob"}}}"#,
        )
        .unwrap();
        let producer = lookup(directory.path(), "knob.stl").unwrap();
        assert_eq!(producer, knob());
        assert!(producer.sources.is_empty() && producer.stl_digest.is_none());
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
