//! Prepares one model revision for publishing on Cadpad Hub.
use crate::{
    Core, Error, Inputs, Result, cadpack,
    native::{
        Document,
        expr::ExprValue,
        project::{apply_overrides, document_from_inputs},
    },
    portable,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// The editable file a Hub listing shares.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishableModel {
    /// Identifies the model on this computer, so publishing again updates its listing.
    pub key: String,
    pub name: String,
    pub entry: String,
    /// `.cadpad` JSON, or `.cadpack` when the model uses other files.
    pub bytes: Vec<u8>,
}

impl Core {
    /// The published file for `revision`, without anything it does not use.
    pub async fn publishable_model(
        &self,
        workspace: &str,
        revision: &str,
    ) -> Result<PublishableModel> {
        let (mut inputs, key) = {
            let workspaces = self.workspace(workspace).await?;
            let stored = &workspaces[workspace].stored;
            if stored.current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The model changed. Publish it again to share the current version",
                ));
            }
            let current = stored.revisions.load(revision).await?;
            let entry = stored
                .native_entry
                .as_deref()
                .unwrap_or(&current.inputs.entry_point);
            let key = match stored.project_directory() {
                Some(directory) => directory.join(entry).to_string_lossy().into_owned(),
                None => workspace.to_owned(),
            };
            (current.inputs.clone(), key)
        };
        let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for digest in inputs.assets.values() {
            if !portable::valid_hash(digest) {
                return Err(Error::domain("INVALID_REQUEST", "Invalid asset digest"));
            }
            // A missing blob is reported by the closure if the model needs it.
            if let Ok(bytes) = tokio::fs::read(self.root.join("blobs").join(digest)).await {
                blobs.insert(digest.clone(), bytes);
            }
        }
        tokio::task::spawn_blocking(move || {
            let document = document_from_inputs(&inputs)?.ok_or_else(|| {
                Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "Only Cadpad models can be published. Imported meshes and STEP files cannot",
                )
            })?;
            let name = document.name.clone();
            bake_parameters(&mut inputs, document)?;
            Ok(PublishableModel {
                key,
                name,
                entry: inputs.entry_point.clone(),
                bytes: shared_file(inputs, &blobs)?,
            })
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not prepare the model"))?
    }
}

/// Parameter values changed outside the document's text are written into it.
/// Computed parameters keep their formula when it already gives the value.
fn bake_parameters(inputs: &mut Inputs, mut document: Document) -> Result<()> {
    let mut changed = false;
    for plain_only in [true, false] {
        let compiled = serde_json::to_value(document.compile_with_sources(&inputs.files)?.parameters)?;
        let mut stale = inputs.parameters.clone();
        if let Some(values) = stale.as_object_mut() {
            values.retain(|name, value| {
                let plain = document.parameters.get(name).is_some_and(|parameter| {
                    matches!(parameter.source(), Some(ExprValue::Number(_)))
                });
                (plain || !plain_only) && value["value"].as_f64() != compiled[name]["value"].as_f64()
            });
            changed |= !values.is_empty();
        }
        apply_overrides(&mut document, &stale)?;
    }
    if changed {
        let text = String::from_utf8(document.to_bytes()?)
            .map_err(|_| Error::domain("INVALID_DOCUMENT", "The model is not valid text"))?;
        inputs.files.insert(inputs.entry_point.clone(), text);
    }
    Ok(())
}

/// A revision also captures its folder's other models, notes and motion setup.
/// Only the entry and the files it references, directly or not, are shared.
fn shared_file(mut inputs: Inputs, blobs: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>> {
    let entry = inputs.entry_point.clone();
    let captured = cadpack::resolve_closure_from_inputs(&inputs, blobs)?;
    let mut used = BTreeSet::from([entry.clone()]);
    let mut pending = vec![entry.clone()];
    while let Some(path) = pending.pop() {
        for reference in captured.references.get(&path).into_iter().flatten() {
            if used.insert(reference.clone()) {
                pending.push(reference.clone());
            }
        }
    }
    let unused: Vec<String> = inputs
        .files
        .keys()
        .filter(|path| !used.contains(*path))
        .cloned()
        .collect();
    for path in unused {
        inputs.files.remove(&path);
    }
    inputs.assets.retain(|name, _| {
        used.contains(name) || used.contains(&format!("{}{name}", cadpack::ASSETS_PREFIX))
    });
    if inputs.files.len() == 1 && inputs.assets.is_empty() {
        return Ok(inputs.files[&entry].as_bytes().to_vec());
    }
    inputs.mesh_edits.clear();
    inputs.parameters = json!({});
    inputs.annotations = json!([]);
    inputs.mechanism = json!({});
    let closure = cadpack::resolve_closure_from_inputs(&inputs, blobs)?;
    if !closure.is_clean() {
        return Err(Error::domain(
            "INCOMPLETE_CLOSURE",
            "Fix missing or changed linked files before publishing",
        )
        .with_details(json!({"issues": closure.issues})));
    }
    cadpack::archive_bytes(&inputs, &entry, &closure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::project::is_native_path;

    fn part(name: &str, extra: &str) -> String {
        format!(
            r#"{{"schema":"cadpad.native/1","version":1,"name":"{name}","units":"mm","parameters":{{"w":{{"value":10,"unit":"mm"}}}},"parts":[{{"id":"part:a","name":"a","features":[{{"id":"feat:a","kind":"box","params":{{"size":["w",10,10]}}}}]}}{extra}],"occurrences":[{{"id":"occ:a","name":"a","part":"part:a"}}],"outputs":[]}}"#
        )
    }

    fn inputs(files: &[(&str, String)]) -> Inputs {
        let mut inputs = Inputs {
            entry_point: files[0].0.into(),
            annotations: json!([{"text": "private note"}]),
            ..Inputs::default()
        };
        inputs.files.clear();
        for (path, source) in files {
            assert!(is_native_path(path));
            inputs.files.insert((*path).into(), source.clone());
        }
        inputs
    }

    #[test]
    fn shares_a_self_contained_model_without_its_folder() {
        let model = part("Bracket", "");
        let shared = shared_file(
            inputs(&[("bracket.cadpad", model.clone()), ("secret.cadpad", part("Secret", ""))]),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(shared, model.as_bytes());
    }

    #[test]
    fn writes_changed_parameters_into_the_file_and_keeps_formulas() {
        let model = part("Bracket", "").replace(
            r#""parameters":{"#,
            r#""parameters":{"half":{"expression":"w/2","unit":"mm"},"#,
        );
        let mut inputs = inputs(&[("bracket.cadpad", model.clone())]);
        let parameters = |w: f64| json!({"w": {"value": w, "unit": "mm"}, "half": {"value": w / 2.0, "unit": "mm"}});
        let document = || Document::parse(model.as_bytes()).unwrap();
        inputs.parameters = parameters(10.0);
        bake_parameters(&mut inputs, document()).unwrap();
        assert_eq!(inputs.files["bracket.cadpad"], model, "unchanged text is kept as written");
        inputs.parameters = parameters(14.0);
        bake_parameters(&mut inputs, document()).unwrap();
        let baked = Document::parse(inputs.files["bracket.cadpad"].as_bytes()).unwrap();
        let values = serde_json::to_value(baked.compile().unwrap().parameters).unwrap();
        assert_eq!(values["w"]["value"], 14.0);
        assert_eq!(values["half"]["value"], 7.0);
        assert!(baked.parameters["half"].expression.is_some());
    }

    #[test]
    fn writes_changed_parameters_into_a_model_with_a_generator() {
        use crate::native_views::tests::{GENERATOR_SOURCE, generator_document};
        let digest = portable::bytes_hash(GENERATOR_SOURCE.as_bytes());
        let document = generator_document(&digest);
        let text = String::from_utf8(document.to_bytes().unwrap()).unwrap();
        let mut inputs = inputs(&[("model.cadpad", text)]);
        inputs.files.insert(
            crate::native::generator::managed_path(&digest),
            GENERATOR_SOURCE.into(),
        );
        inputs.parameters = json!({"w": {"value": 14.0, "unit": "mm"}});
        bake_parameters(&mut inputs, document).unwrap();
        let baked = Document::parse(inputs.files["model.cadpad"].as_bytes()).unwrap();
        let values = baked.compile_with_sources(&inputs.files).unwrap().parameters;
        let values = serde_json::to_value(values).unwrap();
        assert_eq!(values["w"]["value"], 14.0);
    }

    #[test]
    fn archives_linked_models_only() {
        let assembly = part(
            "Assembly",
            r#",{"id":"part:b","name":"b","link":{"path":"bolt.cadpad"}}"#,
        );
        let shared = shared_file(
            inputs(&[
                ("assembly.cadpad", assembly),
                ("bolt.cadpad", part("Bolt", "")),
                ("secret.cadpad", part("Secret", "")),
            ]),
            &BTreeMap::new(),
        )
        .unwrap();
        let archive = cadpack::inspect_archive_bytes(&shared).unwrap();
        let paths: Vec<_> = archive.entries.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(archive.root_entry, "assembly.cadpad");
        assert!(paths.contains(&"bolt.cadpad"), "{paths:?}");
        assert!(!paths.contains(&"secret.cadpad"), "{paths:?}");
        assert!(!String::from_utf8_lossy(&shared).contains("private note"));
    }
}
