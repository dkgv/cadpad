//! Local, non-executing legacy Python project detection, dependency scanning,
//! and non-destructive native project preparation.

use crate::{Core, Error, Result, native, portable};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LegacyPythonKind {
    Model,
    Assembly,
    Dependency,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LegacyPythonFile {
    pub path: String,
    pub kind: LegacyPythonKind,
    pub imports: Vec<String>,
    pub imported_by: Vec<String>,
    pub matched_reference: Option<String>,
    pub line_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LegacyProjectScan {
    pub project_name: String,
    pub directory: String,
    pub has_legacy_python: bool,
    pub python_files: Vec<LegacyPythonFile>,
    pub native_files: Vec<String>,
    pub step_files: Vec<String>,
    pub stl_files: Vec<String>,
    pub default_target_directory: String,
}

fn normalized_stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    stem.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn module_keys_for_path(path: &str) -> Vec<String> {
    let without_ext = path.strip_suffix(".py").unwrap_or(path);
    let dotted = without_ext.replace('/', ".");
    let mut keys = vec![dotted.clone()];
    if let Some(base) = dotted.strip_suffix(".__init__") {
        keys.push(base.to_owned());
    }
    if let Some(last) = dotted.rsplit('.').next() {
        keys.push(last.to_owned());
    }
    keys
}

fn resolve_python_imports(
    path: &str,
    source: &str,
    module_map: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let current_dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let mut found = BTreeSet::new();

    for raw_line in source.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("import ") {
            for part in rest.split(',') {
                let target = part
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim();
                if let Some(candidates) = module_map.get(target) {
                    for candidate in candidates {
                        if candidate != path {
                            found.insert(candidate.clone());
                        }
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("from ") {
            let Some((module_spec, imported_part)) = rest.split_once(" import ") else {
                continue;
            };
            let module_spec = module_spec.trim();
            if module_spec.starts_with('.') {
                let dots = module_spec.chars().take_while(|&c| c == '.').count();
                let tail = &module_spec[dots..];
                let mut base_parts: Vec<&str> = if current_dir.is_empty() {
                    Vec::new()
                } else {
                    current_dir.split('/').collect()
                };
                for _ in 1..dots {
                    base_parts.pop();
                }
                let mut lookup_names = Vec::new();
                if tail.is_empty() {
                    for item in imported_part.split(',') {
                        let name = item.split_whitespace().next().unwrap_or("").trim();
                        if !name.is_empty() && name != "*" {
                            let mut parts = base_parts.clone();
                            parts.push(name);
                            lookup_names.push(parts.join("."));
                        }
                    }
                } else {
                    let mut parts = base_parts;
                    parts.extend(tail.split('.'));
                    lookup_names.push(parts.join("."));
                }
                for key in lookup_names {
                    if let Some(candidates) = module_map.get(&key) {
                        for candidate in candidates {
                            if candidate != path {
                                found.insert(candidate.clone());
                            }
                        }
                    }
                }
            } else if let Some(candidates) = module_map.get(module_spec) {
                for candidate in candidates {
                    if candidate != path {
                        found.insert(candidate.clone());
                    }
                }
            }
        }
    }

    found.into_iter().collect()
}

fn is_helper_filename(path: &str) -> bool {
    let stem = normalized_stem(path);
    matches!(
        stem.as_str(),
        "helper"
            | "helpers"
            | "util"
            | "utils"
            | "common"
            | "config"
            | "constants"
            | "params"
            | "parameters"
            | "dimensions"
            | "hardware"
            | "geometry"
            | "materials"
            | "init"
    )
}

fn classify_python_file(
    path: &str,
    source: &str,
    imports: &[String],
    imported_by: &[String],
) -> LegacyPythonKind {
    let lower = source.to_ascii_lowercase();
    let has_assembly_markers = lower.contains("cq.assembly")
        || lower.contains("assembly(")
        || (imports.len() >= 2
            && (lower.contains(".add(") || normalized_stem(path).contains("assembly") || normalized_stem(path) == "main"));

    if has_assembly_markers {
        return LegacyPythonKind::Assembly;
    }

    let has_model_output = lower.contains("show_object(")
        || lower.contains("show(")
        || lower.contains("exporters.export")
        || lower.contains("if __name__");

    if !imported_by.is_empty() && (!has_model_output || is_helper_filename(path)) {
        return LegacyPythonKind::Dependency;
    }

    LegacyPythonKind::Model
}

fn match_reference_geometry(
    py_path: &str,
    step_files: &[String],
    stl_files: &[String],
) -> Option<String> {
    let target = normalized_stem(py_path);
    if target.is_empty() {
        return None;
    }
    step_files
        .iter()
        .find(|p| normalized_stem(p) == target)
        .or_else(|| stl_files.iter().find(|p| normalized_stem(p) == target))
        .cloned()
}

fn default_native_target_dir(source_dir: &Path) -> PathBuf {
    let first = source_dir.join("native");
    if !first.exists() {
        return first;
    }
    for index in 2..=99 {
        let candidate = source_dir.join(format!("native-{index}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    source_dir.join("native-copy")
}

/// Scan a project folder locally without executing Python.
pub fn scan_legacy_project(directory: &Path) -> Result<LegacyProjectScan> {
    let root = directory.canonicalize()?;
    let project_name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Project")
        .to_owned();

    let (model_files, _) = portable::list_project_model_tree(&root)?;
    let mut step_files = Vec::new();
    let mut stl_files = Vec::new();
    for path in model_files {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".step") || lower.ends_with(".stp") {
            step_files.push(path);
        } else if lower.ends_with(".stl") {
            stl_files.push(path);
        }
    }

    let mut native_files = Vec::new();
    let mut py_sources = BTreeMap::new();
    for path in portable::python_entry_points(&root)? {
        if native::project::is_native_path(&path) {
            native_files.push(path);
            continue;
        }
        let Some(bytes) = portable::read_if_present(
            &portable::checked_path(&root, &path)?,
            portable::SOURCE_LIMIT,
        )?
        else {
            continue;
        };
        let source = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        if source.starts_with("# Generated Cadpad entry point.")
            || source.as_str() == portable::PROJECT_BROWSER_SOURCE
        {
            continue;
        }
        py_sources.insert(path, source);
    }

    let mut module_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in py_sources.keys() {
        for key in module_keys_for_path(path) {
            module_map.entry(key).or_default().push(path.clone());
        }
    }

    let mut imports_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut imported_by_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, source) in &py_sources {
        let imports = resolve_python_imports(path, source, &module_map);
        for target in &imports {
            imported_by_map
                .entry(target.clone())
                .or_default()
                .push(path.clone());
        }
        imports_map.insert(path.clone(), imports);
    }

    let python_files = py_sources
        .iter()
        .map(|(path, source)| {
            let imports = imports_map.get(path).cloned().unwrap_or_default();
            let mut imported_by = imported_by_map.get(path).cloned().unwrap_or_default();
            imported_by.sort();
            imported_by.dedup();
            let kind = classify_python_file(path, source, &imports, &imported_by);
            let matched_reference = match_reference_geometry(path, &step_files, &stl_files);
            LegacyPythonFile {
                path: path.clone(),
                kind,
                imports,
                imported_by,
                matched_reference,
                line_count: source.lines().count(),
            }
        })
        .collect::<Vec<_>>();

    Ok(LegacyProjectScan {
        project_name,
        directory: root.to_string_lossy().into_owned(),
        has_legacy_python: !python_files.is_empty(),
        python_files,
        native_files,
        step_files,
        stl_files,
        default_target_directory: default_native_target_dir(&root)
            .to_string_lossy()
            .into_owned(),
    })
}

/// Create a non-destructive `native` folder for a legacy project: initialize
/// `.cadpad` and copy only STEP files, which native models can import. STLs are
/// outputs of the Python models; the new `.cadpad` sources export their own, and
/// the originals stay readable in the source project as comparison references.
pub fn prepare_native_migration_directory(
    source_directory: &Path,
    target_directory: Option<&Path>,
) -> Result<PathBuf> {
    let source_root = source_directory.canonicalize()?;
    let target_root = match target_directory {
        Some(dir) => dir.to_path_buf(),
        None => default_native_target_dir(&source_root),
    };
    if target_root.exists() {
        return Err(Error::domain(
            "ALREADY_EXISTS",
            format!(
                "Target migration directory already exists: {}",
                target_root.display()
            ),
        ));
    }
    std::fs::create_dir_all(&target_root)?;
    portable::initialize_project_browser(&target_root)?;

    let (model_files, _) = portable::list_project_model_tree(&source_root)?;
    for rel in model_files {
        if rel == "native" || rel.starts_with("native/") || rel.starts_with("native-") {
            continue;
        }
        if portable::model_file_format(&rel) != Some("step") {
            continue;
        }
        let src = portable::checked_path(&source_root, &rel)?;
        let dst = target_root.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst)?;
    }
    Ok(target_root)
}

impl Core {
    pub async fn scan_legacy_project(&self, workspace: &str) -> Result<LegacyProjectScan> {
        let directory = self.project_directory(workspace).await?;
        tokio::task::spawn_blocking(move || scan_legacy_project(&directory))
            .await
            .map_err(|_| Error::domain("IO_ERROR", "Could not scan project directory"))?
    }

    pub async fn prepare_migration_project(
        &self,
        workspace: &str,
        target_directory: Option<PathBuf>,
        actor: &str,
    ) -> Result<Value> {
        let source_dir = self.project_directory(workspace).await?;
        let scan = tokio::task::spawn_blocking({
            let source_dir = source_dir.clone();
            move || scan_legacy_project(&source_dir)
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not scan project directory"))??;

        let target_dir = tokio::task::spawn_blocking(move || {
            prepare_native_migration_directory(&source_dir, target_directory.as_deref())
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not create migration directory"))??;

        // The UI opens the target like any other project, so it needs the full project view
        // (revision, model, activity), not the bare OpenedProject handle.
        let opened = self.open_project(target_dir, actor).await?;
        self.focus_workspace(&opened.workspace_id).await?;
        let target_project = self.get_project(&opened.workspace_id).await?;
        Ok(json!({
            "source_workspace_id": workspace,
            "target_project": target_project,
            "scan": scan,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_models_assemblies_dependencies_and_references_without_python() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("stringer");
        std::fs::create_dir_all(root.join("parts")).unwrap();
        std::fs::write(
            root.join("dimensions.py"),
            "WIDTH = 400\nHEIGHT = 40\n",
        )
        .unwrap();
        std::fs::write(
            root.join("parts/bracket.py"),
            "import cadquery as cq\nfrom dimensions import WIDTH\ndef make():\n    return cq.Workplane('XY').box(WIDTH, 20, 5)\n",
        )
        .unwrap();
        std::fs::write(
            root.join("main.py"),
            "import cadquery as cq\nfrom parts import bracket\nfrom dimensions import HEIGHT\nassy = cq.Assembly()\nassy.add(bracket.make())\n",
        )
        .unwrap();
        std::fs::write(root.join("bracket.step"), "ISO-10303-21;\nEND-ISO-10303-21;\n").unwrap();

        let scan = scan_legacy_project(&root).unwrap();
        assert!(scan.has_legacy_python);
        assert_eq!(scan.project_name, "stringer");
        assert_eq!(scan.step_files, vec!["bracket.step"]);

        let dims = scan
            .python_files
            .iter()
            .find(|f| f.path == "dimensions.py")
            .unwrap();
        assert_eq!(dims.kind, LegacyPythonKind::Dependency);
        assert_eq!(dims.imported_by.len(), 2);

        let bracket = scan
            .python_files
            .iter()
            .find(|f| f.path == "parts/bracket.py")
            .unwrap();
        assert_eq!(bracket.kind, LegacyPythonKind::Model);
        assert_eq!(bracket.matched_reference.as_deref(), Some("bracket.step"));

        let main = scan
            .python_files
            .iter()
            .find(|f| f.path == "main.py")
            .unwrap();
        assert_eq!(main.kind, LegacyPythonKind::Assembly);
    }

    #[test]
    fn prepares_non_destructive_native_directory_copying_only_exchange_files() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("demo");
        std::fs::create_dir_all(src.join("assets")).unwrap();
        std::fs::write(src.join("part.py"), "import cadquery as cq\n").unwrap();
        std::fs::write(src.join("assets/part.stl"), "solid x\nendsolid x\n").unwrap();
        std::fs::write(src.join("bracket.step"), "ISO-10303-21;\nEND-ISO-10303-21;\n").unwrap();

        let dst = prepare_native_migration_directory(&src, None).unwrap();
        assert!(dst.ends_with("demo/native"));
        assert!(dst.join(".cadpad").is_dir());
        assert!(!dst.join("assets/part.stl").exists());
        assert!(dst.join("bracket.step").is_file());
        assert!(!dst.join("part.py").exists());
        assert!(!dst.join("legacy").exists());
        assert!(src.join("part.py").is_file());
    }
}
