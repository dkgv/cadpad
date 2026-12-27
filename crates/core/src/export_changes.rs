//! Diff-based export change detection for the Export dialog.
//!
//! Inside a Git repository, compares project models (and individual parts of
//! `.cadpad` models) against `HEAD`, another branch/tag, or a recent commit.
//! Outside Git, compares against the workspace's revision history (starting
//! from "Since opened") or a recent modification time window.
use crate::{
    Core, Inputs, Result,
    native::{
        self,
        doc::{Plan, PlanOccurrence, PlanPart},
    },
    portable, project_entry,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

const MAX_REFS: usize = 20;
const MAX_TAGS: usize = 8;
const MAX_COMMITS: usize = 15;
const MAX_HISTORY: usize = 10;
const MAX_HISTORY_EXTRA: usize = 8;
const MAX_SUBJECT_CHARS: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct DiffBase {
    id: String,
    label: String,
    group: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct DiffPart {
    instance_id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct DiffModel {
    change: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parts: Option<Vec<DiffPart>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct DiffResponse {
    mode: &'static str,
    base: Option<String>,
    bases: Vec<DiffBase>,
    models: BTreeMap<String, DiffModel>,
}

fn empty_diff() -> Value {
    serde_json::to_value(DiffResponse {
        mode: "none",
        base: None,
        bases: Vec::new(),
        models: BTreeMap::new(),
    })
    .expect("serializable diff")
}

fn truncate_chars(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn file_hash(root: &Path, path: &str) -> Option<String> {
    let path = portable::checked_path(root, path).ok()?;
    Some(portable::bytes_hash(&fs::read(path).ok()?))
}

fn file_mtime(root: &Path, path: &str) -> Option<SystemTime> {
    let path = portable::checked_path(root, path).ok()?;
    fs::metadata(path).ok()?.modified().ok()
}

fn current_model_paths(root: &Path) -> Result<BTreeSet<String>> {
    let mut paths: BTreeSet<String> = portable::model_entry_points(root)?.into_iter().collect();
    paths.extend(portable::list_model_files(root)?);
    Ok(paths)
}

fn current_native_files(root: &Path) -> Result<BTreeMap<String, String>> {
    let mut files = native::component::native_files(root)?;
    if let Ok(generators) = portable::read_managed_generator_sources(root) {
        for (path, source) in generators {
            files.entry(path).or_insert(source);
        }
    }
    Ok(files)
}

fn declared_asset_paths(entry: &str, files: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for dep in native::project::native_dependency_closure(entry, files) {
        let Some(text) = files.get(&dep) else {
            continue;
        };
        if !native::project::is_native_path(&dep) {
            continue;
        }
        let Ok(document) = native::Document::parse(text.as_bytes()) else {
            continue;
        };
        for asset in document.assets.values() {
            paths.insert(asset.path.clone());
        }
    }
    paths
}

/// Occurrences whose placement mirrors their part. The part key is taken before
/// placement, so a mirrored occurrence is still a different print.
fn mirrored_occurrences(occurrences: &[PlanOccurrence]) -> BTreeSet<String> {
    let by_id: BTreeMap<&str, &PlanOccurrence> =
        occurrences.iter().map(|occ| (occ.id.as_str(), occ)).collect();
    occurrences
        .iter()
        .filter(|occ| {
            let mut odd = false;
            let mut cursor = Some(occ.id.as_str());
            for _ in 0..=by_id.len() {
                let Some(current) = cursor.and_then(|id| by_id.get(id)) else {
                    break;
                };
                odd ^= current.mirror.as_deref().is_some_and(|plane| !plane.is_empty());
                cursor = current.parent.as_deref();
            }
            odd
        })
        .map(|occ| occ.id.clone())
        .collect()
}

fn compile_plan(
    entry: &str,
    files: &BTreeMap<String, String>,
    asset_hash: impl Fn(&str, &str) -> Option<String>,
) -> Option<Plan> {
    let text = files.get(entry)?;
    let document = native::Document::parse(text.as_bytes()).ok()?;
    let mut assets = BTreeMap::new();
    for dep in native::project::native_dependency_closure(entry, files) {
        let Some(dep_text) = files.get(&dep) else {
            continue;
        };
        if !native::project::is_native_path(&dep) {
            continue;
        }
        let Ok(dep_doc) = native::Document::parse(dep_text.as_bytes()) else {
            continue;
        };
        for (name, asset) in &dep_doc.assets {
            if let Some(hash) = asset_hash(name, &asset.path).or_else(|| asset.sha256.clone()) {
                assets.entry(name.clone()).or_insert_with(|| hash.clone());
                assets.entry(asset.path.clone()).or_insert(hash);
            }
        }
    }
    let inputs = Inputs {
        entry_point: entry.to_owned(),
        files: files.clone().into(),
        assets,
        ..Inputs::default()
    };
    native::project::compile_entry(&document, entry, &inputs)
        .ok()
        .map(|compiled| compiled.plan)
}

fn diff_plans(base_plan: Option<&Plan>, current_plan: &Plan) -> (Option<&'static str>, Vec<DiffPart>) {
    let base_shapes: BTreeMap<&str, (&str, bool)> = if let Some(base) = base_plan {
        let base_parts: BTreeMap<&str, &PlanPart> =
            base.parts.iter().map(|part| (part.id.as_str(), part)).collect();
        let base_mirrored = mirrored_occurrences(&base.occurrences);
        base.occurrences
            .iter()
            .filter(|occ| occ.visible)
            .map(|occ| {
                let key = base_parts
                    .get(occ.part.as_str())
                    .map(|part| part.key.as_str())
                    .unwrap_or_default();
                (occ.id.as_str(), (key, base_mirrored.contains(&occ.id)))
            })
            .collect()
    } else {
        BTreeMap::new()
    };

    let current_parts: BTreeMap<&str, &PlanPart> = current_plan
        .parts
        .iter()
        .map(|part| (part.id.as_str(), part))
        .collect();
    let current_mirrored = mirrored_occurrences(&current_plan.occurrences);

    let mut parts = Vec::with_capacity(current_plan.occurrences.len());
    let mut any_change = false;
    for occ in &current_plan.occurrences {
        let part = current_parts.get(occ.part.as_str()).copied();
        let instance_id = if occ.name.is_empty() {
            part.map(|p| p.name.as_str()).unwrap_or(occ.id.as_str())
        } else {
            occ.name.as_str()
        };
        let change = if !occ.visible {
            None
        } else if base_plan.is_none() {
            any_change = true;
            Some("new")
        } else {
            let shape = (
                part.map(|p| p.key.as_str()).unwrap_or_default(),
                current_mirrored.contains(&occ.id),
            );
            match base_shapes.get(occ.id.as_str()) {
                None => {
                    any_change = true;
                    Some("new")
                }
                Some(prev) if *prev == shape => None,
                Some(_) => {
                    any_change = true;
                    Some("changed")
                }
            }
        };
        parts.push(DiffPart {
            instance_id: instance_id.to_owned(),
            name: instance_id.to_owned(),
            change,
        });
    }

    let model_change = if base_plan.is_none() {
        Some("new")
    } else if any_change {
        Some("changed")
    } else {
        None
    };
    (model_change, parts)
}

fn new_native_model(
    entry: &str,
    files: &BTreeMap<String, String>,
    asset_hash: impl Fn(&str, &str) -> Option<String>,
) -> DiffModel {
    let parts = compile_plan(entry, files, asset_hash).map(|plan| diff_plans(None, &plan).1);
    DiffModel {
        change: "new",
        parts,
    }
}

// ---------------------------------------------------------------------------
// Git helpers
// ---------------------------------------------------------------------------

fn git_command(directory: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .arg("-C")
        .arg(crate::platform::plain_path(directory))
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output)
}

fn git_repo(directory: &Path) -> Option<(PathBuf, String)> {
    let output = git_command(directory, &["rev-parse", "--show-toplevel"])?;
    let toplevel = String::from_utf8(output.stdout).ok()?;
    let root = PathBuf::from(toplevel.trim()).canonicalize().ok()?;
    let project = directory.canonicalize().ok()?;
    let relative = project.strip_prefix(&root).ok()?;
    let prefix = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Some((root, prefix))
}

fn valid_git_ref(base: &str) -> bool {
    !base.is_empty() && !base.starts_with('-') && !base.contains('\0')
}

fn git_text(toplevel: &Path, args: &[&str]) -> Option<String> {
    let output = git_command(toplevel, args)?;
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned())
}

fn git_with_prefix(toplevel: &Path, prefix: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut full: Vec<&str> = args.to_vec();
    if !prefix.is_empty() {
        full.push("--");
        full.push(prefix);
    }
    git_command(toplevel, &full).map(|out| out.stdout)
}

fn relative_to_prefix(path: &str, prefix: &str) -> Option<String> {
    let relative = if prefix.is_empty() {
        path
    } else {
        path.strip_prefix(prefix)?.strip_prefix('/')?
    };
    if relative.is_empty()
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(relative.to_owned())
}

/// Parse `git ls-tree -r -z <oid>` output into `project-relative path -> blob oid`.
fn parse_ls_tree(bytes: &[u8], prefix: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for record in bytes.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let Some((meta, path_bytes)) = record
            .iter()
            .position(|byte| *byte == b'\t')
            .map(|idx| (&record[..idx], &record[idx + 1..]))
        else {
            continue;
        };
        let Ok(meta) = std::str::from_utf8(meta) else {
            continue;
        };
        let Ok(path) = std::str::from_utf8(path_bytes) else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let (_mode, kind, oid) = (fields.next(), fields.next(), fields.next());
        if kind != Some("blob") {
            continue;
        }
        let Some(oid) = oid else {
            continue;
        };
        if let Some(rel) = relative_to_prefix(path, prefix) {
            out.insert(rel, oid.to_owned());
        }
    }
    out
}

#[derive(Default, Debug, PartialEq, Eq)]
struct GitChanges {
    modified: BTreeSet<String>,
    added: BTreeSet<String>,
    deleted: BTreeSet<String>,
    /// `new_path -> old_path` for renames where both paths lie inside the project prefix.
    renames: BTreeMap<String, String>,
}

/// Parse `git diff --name-status -M -z <base>` output scoped to `prefix`.
fn parse_name_status(bytes: &[u8], prefix: &str) -> GitChanges {
    let mut changes = GitChanges::default();
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(status_bytes) = fields.next() {
        if status_bytes.is_empty() {
            break;
        }
        let Ok(status) = std::str::from_utf8(status_bytes) else {
            continue;
        };
        let code = status.as_bytes()[0];
        if matches!(code, b'R' | b'C') {
            let (Some(old_bytes), Some(new_bytes)) = (fields.next(), fields.next()) else {
                break;
            };
            let (Ok(old_raw), Ok(new_raw)) =
                (std::str::from_utf8(old_bytes), std::str::from_utf8(new_bytes))
            else {
                continue;
            };
            let old_rel = relative_to_prefix(old_raw, prefix);
            let new_rel = relative_to_prefix(new_raw, prefix);
            if code == b'R' {
                match (old_rel, new_rel) {
                    (Some(old), Some(new)) => {
                        let score: u32 = status[1..].parse().unwrap_or(0);
                        if score < 100 {
                            changes.modified.insert(new.clone());
                        }
                        changes.renames.insert(new, old);
                    }
                    (None, Some(new)) => {
                        changes.added.insert(new);
                    }
                    (Some(old), None) => {
                        changes.deleted.insert(old);
                    }
                    (None, None) => {}
                }
            } else if let Some(new) = new_rel {
                changes.added.insert(new);
            }
        } else {
            let Some(path_bytes) = fields.next() else {
                break;
            };
            let Ok(path_raw) = std::str::from_utf8(path_bytes) else {
                continue;
            };
            let Some(rel) = relative_to_prefix(path_raw, prefix) else {
                continue;
            };
            match code {
                b'A' => {
                    changes.added.insert(rel);
                }
                b'D' => {
                    changes.deleted.insert(rel);
                }
                _ => {
                    changes.modified.insert(rel);
                }
            }
        }
    }
    changes
}

fn parse_nul_paths(bytes: &[u8], prefix: &str) -> BTreeSet<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|item| !item.is_empty())
        .filter_map(|item| std::str::from_utf8(item).ok())
        .filter_map(|path| relative_to_prefix(path, prefix))
        .collect()
}

/// Fetch multiple Git blobs in a single `git cat-file --batch` invocation.
fn read_git_blobs(toplevel: &Path, oids: &BTreeSet<String>) -> BTreeMap<String, Vec<u8>> {
    let mut results = BTreeMap::new();
    if oids.is_empty() {
        return results;
    }
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = command
        .arg("-C")
        .arg(crate::platform::plain_path(toplevel))
        .args(["cat-file", "--batch"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return results;
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.wait();
        return results;
    };
    let Some(stdout) = child.stdout.take() else {
        drop(stdin);
        let _ = child.wait();
        return results;
    };

    let requests: Vec<String> = oids.iter().cloned().collect();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for oid in &requests {
                if writeln!(stdin, "{oid}").is_err() {
                    break;
                }
            }
        });
        let mut reader = BufReader::new(stdout);
        let mut header = String::new();
        loop {
            header.clear();
            match reader.read_line(&mut header) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = header.trim_end_matches(&['\r', '\n'][..]);
            let mut parts = line.split_whitespace();
            let Some(oid) = parts.next() else {
                continue;
            };
            let Some(kind) = parts.next() else {
                continue;
            };
            if kind == "missing" {
                continue;
            }
            let Some(size) = parts.next().and_then(|s| s.parse::<usize>().ok()) else {
                break;
            };
            let mut body = vec![0u8; size];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            let mut newline = [0u8; 1];
            let _ = reader.read_exact(&mut newline);
            if kind == "blob" {
                results.insert(oid.to_owned(), body);
            }
        }
    });
    let _ = child.wait();
    results
}

fn collect_git_bases(toplevel: &Path, prefix: &str, head_oid: &str) -> Vec<DiffBase> {
    let mut bases = Vec::new();
    let branch = git_text(toplevel, &["symbolic-ref", "--short", "-q", "HEAD"]);
    let head_detail = branch
        .clone()
        .or_else(|| git_text(toplevel, &["log", "-1", "--format=%s", "HEAD"]))
        .unwrap_or_default();
    bases.push(DiffBase {
        id: "HEAD".to_owned(),
        label: "Uncommitted (HEAD)".to_owned(),
        group: "head",
        detail: head_detail,
    });

    if let Some(output) = git_command(
        toplevel,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &format!("--count={MAX_REFS}"),
            "--format=%(refname)%00%(refname:short)%00%(objectname)",
            "refs/heads",
            "refs/tags",
        ],
    ) && let Ok(text) = String::from_utf8(output.stdout)
    {
        let mut tag_count = 0;
        for line in text.lines() {
            let mut fields = line.split('\0');
            let (Some(refname), Some(short), Some(_oid)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if refname.starts_with("refs/heads/") {
                if branch.as_deref() == Some(short) {
                    continue;
                }
                bases.push(DiffBase {
                    id: refname.to_owned(),
                    label: short.to_owned(),
                    group: "branch",
                    detail: String::new(),
                });
            } else if refname.starts_with("refs/tags/") && tag_count < MAX_TAGS {
                tag_count += 1;
                bases.push(DiffBase {
                    id: refname.to_owned(),
                    label: short.to_owned(),
                    group: "tag",
                    detail: String::new(),
                });
            }
        }
    }

    let limit = format!("-n{}", MAX_COMMITS + 1);
    if let Some(bytes) = git_with_prefix(
        toplevel,
        prefix,
        &["log", &limit, "--format=%H%x00%h%x00%s"],
    ) && let Ok(text) = String::from_utf8(bytes)
    {
        let mut added = 0;
        for line in text.lines() {
            if added >= MAX_COMMITS {
                break;
            }
            let mut fields = line.split('\0');
            let (Some(full), Some(short), Some(subject)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if full == head_oid {
                continue;
            }
            added += 1;
            bases.push(DiffBase {
                id: full.to_owned(),
                label: format!("{short} · {}", truncate_chars(subject, MAX_SUBJECT_CHARS)),
                group: "commit",
                detail: subject.to_owned(),
            });
        }
    }
    bases
}

fn diff_git(root: &Path, toplevel: &Path, prefix: &str, requested: Option<&str>) -> Result<DiffResponse> {
    let model_paths = current_model_paths(root)?;
    let disk_files = current_native_files(root)?;
    let disk_asset_hash = |_: &str, path: &str| file_hash(root, path);

    let Some(head_oid) = git_text(toplevel, &["rev-parse", "--verify", "--quiet", "HEAD"]) else {
        // Unborn repository (no commits yet): every model on disk is new.
        let mut models = BTreeMap::new();
        for entry in model_paths {
            let model = if native::project::is_native_path(&entry) {
                new_native_model(&entry, &disk_files, disk_asset_hash)
            } else {
                DiffModel {
                    change: "new",
                    parts: None,
                }
            };
            models.insert(entry, model);
        }
        return Ok(DiffResponse {
            mode: "git",
            base: Some("EMPTY".to_owned()),
            bases: vec![DiffBase {
                id: "EMPTY".to_owned(),
                label: "Empty repository".to_owned(),
                group: "head",
                detail: "No commits yet".to_owned(),
            }],
            models,
        });
    };

    let bases = collect_git_bases(toplevel, prefix, &head_oid);
    let (active_base, base_oid) = match requested.filter(|b| valid_git_ref(b)) {
        Some(candidate) => {
            let commit_spec = format!("{candidate}^{{commit}}");
            match git_text(toplevel, &["rev-parse", "--verify", "--quiet", &commit_spec]) {
                Some(oid) => (candidate.to_owned(), oid),
                None => ("HEAD".to_owned(), head_oid.clone()),
            }
        }
        None => ("HEAD".to_owned(), head_oid.clone()),
    };

    let base_blobs = git_with_prefix(toplevel, prefix, &["ls-tree", "-r", "-z", &base_oid])
        .map(|bytes| parse_ls_tree(&bytes, prefix))
        .unwrap_or_default();
    let mut changes = git_with_prefix(
        toplevel,
        prefix,
        &["diff", "--name-status", "-M", "-z", &base_oid],
    )
    .map(|bytes| parse_name_status(&bytes, prefix))
    .unwrap_or_default();
    if let Some(bytes) = git_with_prefix(
        toplevel,
        prefix,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ) {
        changes.added.extend(parse_nul_paths(&bytes, prefix));
    }

    let is_touched = |path: &str| {
        changes.modified.contains(path)
            || changes.added.contains(path)
            || changes.deleted.contains(path)
            || changes.renames.contains_key(path)
    };

    // Determine which native models need base-blob compilation.
    let mut need_base: Vec<(String, String)> = Vec::new();
    let mut new_entries: BTreeSet<String> = BTreeSet::new();
    for entry in &model_paths {
        if !native::project::is_native_path(entry) {
            continue;
        }
        let renamed_from = changes.renames.get(entry);
        let existed_at_base = base_blobs.contains_key(entry) || renamed_from.is_some();
        if !existed_at_base || changes.added.contains(entry) {
            new_entries.insert(entry.clone());
            continue;
        }
        let base_entry = renamed_from.unwrap_or(entry);
        let self_modified = changes.modified.contains(entry);
        let current_closure = native::project::native_dependency_closure(entry, &disk_files);
        let dep_touched = current_closure
            .iter()
            .any(|path| path != entry && is_touched(path));
        let asset_touched = declared_asset_paths(entry, &disk_files)
            .iter()
            .any(|path| is_touched(path));
        if self_modified || dep_touched || asset_touched {
            need_base.push((entry.clone(), base_entry.clone()));
        }
    }

    // Fetch all needed base `.cadpad` and generator blobs in one batch.
    let mut oids_to_fetch = BTreeSet::new();
    if !need_base.is_empty() {
        for (path, oid) in &base_blobs {
            if native::project::is_native_path(path)
                || crate::cadpack::is_managed_generator_path(path)
            {
                oids_to_fetch.insert(oid.clone());
            }
        }
    }
    let mut fetched = read_git_blobs(toplevel, &oids_to_fetch);

    let mut base_files = BTreeMap::new();
    for (path, source) in &disk_files {
        // Content-addressed generator sidecars may not be tracked in Git.
        if crate::cadpack::is_managed_generator_path(path) {
            base_files.insert(path.clone(), source.clone());
        }
    }
    if !need_base.is_empty() {
        for (path, oid) in &base_blobs {
            if (native::project::is_native_path(path)
                || crate::cadpack::is_managed_generator_path(path))
                && let Some(bytes) = fetched.get(oid)
                && let Ok(text) = String::from_utf8(bytes.clone())
            {
                base_files.insert(path.clone(), text);
            }
        }
        // Also fetch any assets declared by the base closures.
        let mut asset_oids = BTreeSet::new();
        for (_, base_entry) in &need_base {
            for asset_path in declared_asset_paths(base_entry, &base_files) {
                if let Some(oid) = base_blobs.get(&asset_path)
                    && !fetched.contains_key(oid)
                {
                    asset_oids.insert(oid.clone());
                }
            }
        }
        if !asset_oids.is_empty() {
            fetched.extend(read_git_blobs(toplevel, &asset_oids));
        }
    }

    let base_asset_hashes: BTreeMap<String, String> = if !need_base.is_empty() {
        let mut hashes = BTreeMap::new();
        for (_, base_entry) in &need_base {
            for asset_path in declared_asset_paths(base_entry, &base_files) {
                if let Some(bytes) = base_blobs.get(&asset_path).and_then(|oid| fetched.get(oid)) {
                    hashes.insert(asset_path, portable::bytes_hash(bytes));
                }
            }
        }
        hashes
    } else {
        BTreeMap::new()
    };

    let base_lookup: BTreeMap<String, String> = need_base.into_iter().collect();
    let mut models = BTreeMap::new();
    for entry in &model_paths {
        if native::project::is_native_path(entry) {
            if new_entries.contains(entry) {
                models.insert(
                    entry.clone(),
                    new_native_model(entry, &disk_files, disk_asset_hash),
                );
            } else if let Some(base_entry) = base_lookup.get(entry) {
                let base_plan = compile_plan(base_entry, &base_files, |_, path| {
                    base_asset_hashes.get(path).cloned()
                });
                let current_plan = compile_plan(entry, &disk_files, disk_asset_hash);
                match (base_plan, current_plan) {
                    (Some(bp), Some(cp)) => {
                        let (model_change, parts) = diff_plans(Some(&bp), &cp);
                        if let Some(change) = model_change {
                            models.insert(
                                entry.clone(),
                                DiffModel {
                                    change,
                                    parts: Some(parts),
                                },
                            );
                        }
                    }
                    _ => {
                        models.insert(
                            entry.clone(),
                            DiffModel {
                                change: "changed",
                                parts: None,
                            },
                        );
                    }
                }
            }
        } else {
            let renamed_from = changes.renames.get(entry);
            let existed_at_base = base_blobs.contains_key(entry) || renamed_from.is_some();
            if changes.added.contains(entry) || !existed_at_base {
                models.insert(
                    entry.clone(),
                    DiffModel {
                        change: "new",
                        parts: None,
                    },
                );
            } else if changes.modified.contains(entry) {
                models.insert(
                    entry.clone(),
                    DiffModel {
                        change: "changed",
                        parts: None,
                    },
                );
            }
        }
    }

    Ok(DiffResponse {
        mode: "git",
        base: Some(active_base),
        bases,
        models,
    })
}

// ---------------------------------------------------------------------------
// Non-Git fallback: workspace history + recent mtime windows
// ---------------------------------------------------------------------------

fn mtime_bases() -> Vec<DiffBase> {
    vec![
        DiffBase {
            id: "mtime:1h".to_owned(),
            label: "Last hour".to_owned(),
            group: "recent",
            detail: String::new(),
        },
        DiffBase {
            id: "mtime:24h".to_owned(),
            label: "Last 24 hours".to_owned(),
            group: "recent",
            detail: String::new(),
        },
        DiffBase {
            id: "mtime:7d".to_owned(),
            label: "Last 7 days".to_owned(),
            group: "recent",
            detail: String::new(),
        },
    ]
}

fn mtime_window(base: &str) -> Option<Duration> {
    match base {
        "mtime:1h" => Some(Duration::from_secs(3600)),
        "mtime:24h" => Some(Duration::from_secs(86_400)),
        "mtime:7d" => Some(Duration::from_secs(7 * 86_400)),
        _ => None,
    }
}

fn diff_mtime(root: &Path, window: Duration) -> Result<BTreeMap<String, DiffModel>> {
    let cutoff = SystemTime::now().checked_sub(window).unwrap_or(SystemTime::UNIX_EPOCH);
    let model_paths = current_model_paths(root)?;
    let disk_files = current_native_files(root)?;
    let mut models = BTreeMap::new();
    for entry in model_paths {
        let latest = if native::project::is_native_path(&entry) {
            let mut paths = native::project::native_dependency_closure(&entry, &disk_files);
            paths.extend(declared_asset_paths(&entry, &disk_files));
            paths.into_iter().filter_map(|p| file_mtime(root, &p)).max()
        } else {
            file_mtime(root, &entry)
        };
        if latest.is_some_and(|time| time >= cutoff) {
            models.insert(
                entry,
                DiffModel {
                    change: "changed",
                    parts: None,
                },
            );
        }
    }
    Ok(models)
}

fn native_closure_matches(
    root: &Path,
    entry: &str,
    disk_files: &BTreeMap<String, String>,
    base_inputs: &Inputs,
) -> bool {
    let disk_closure = native::project::native_dependency_closure(entry, disk_files);
    let base_closure = native::project::native_dependency_closure(entry, &base_inputs.files);
    if disk_closure != base_closure {
        return false;
    }
    for path in &disk_closure {
        if disk_files.get(path) != base_inputs.files.get(path) {
            return false;
        }
    }
    let disk_assets = declared_asset_paths(entry, disk_files);
    let base_assets = declared_asset_paths(entry, &base_inputs.files);
    if disk_assets != base_assets {
        return false;
    }
    for path in &disk_assets {
        let base_hash = base_inputs.assets.get(path).cloned();
        let disk_hash = file_hash(root, path);
        if base_hash.is_some() && base_hash != disk_hash {
            return false;
        }
    }
    true
}

fn diff_revision(root: &Path, base_inputs: &Inputs) -> Result<BTreeMap<String, DiffModel>> {
    let model_paths = current_model_paths(root)?;
    let disk_files = current_native_files(root)?;
    let disk_asset_hash = |_: &str, path: &str| file_hash(root, path);
    let base_asset_hash = |name: &str, path: &str| {
        base_inputs
            .assets
            .get(name)
            .or_else(|| base_inputs.assets.get(path))
            .cloned()
    };
    let mut models = BTreeMap::new();
    for entry in model_paths {
        if native::project::is_native_path(&entry) {
            if !base_inputs.files.contains_key(&entry) {
                models.insert(
                    entry.clone(),
                    new_native_model(&entry, &disk_files, disk_asset_hash),
                );
                continue;
            }
            if native_closure_matches(root, &entry, &disk_files, base_inputs) {
                continue;
            }
            let base_plan = compile_plan(&entry, &base_inputs.files, base_asset_hash);
            let current_plan = compile_plan(&entry, &disk_files, disk_asset_hash);
            match (base_plan, current_plan) {
                (Some(bp), Some(cp)) => {
                    let (model_change, parts) = diff_plans(Some(&bp), &cp);
                    if let Some(change) = model_change {
                        models.insert(
                            entry,
                            DiffModel {
                                change,
                                parts: Some(parts),
                            },
                        );
                    }
                }
                _ => {
                    models.insert(
                        entry,
                        DiffModel {
                            change: "changed",
                            parts: None,
                        },
                    );
                }
            }
        } else if entry.to_ascii_lowercase().ends_with(".py") {
            let Some(base_text) = base_inputs.files.get(&entry) else {
                models.insert(
                    entry,
                    DiffModel {
                        change: "new",
                        parts: None,
                    },
                );
                continue;
            };
            let current_text = portable::checked_path(root, &entry)
                .ok()
                .and_then(|path| fs::read_to_string(path).ok());
            if current_text.as_deref() != Some(base_text.as_str()) {
                models.insert(
                    entry,
                    DiffModel {
                        change: "changed",
                        parts: None,
                    },
                );
            }
        } else {
            let asset_key = project_entry::model_file_asset(&entry);
            let Some(base_hash) = base_inputs
                .assets
                .get(&asset_key)
                .or_else(|| base_inputs.assets.get(&entry))
            else {
                // Pre-existing binary files outside the snapshot are not marked new.
                continue;
            };
            if file_hash(root, &entry).as_deref() != Some(base_hash.as_str()) {
                models.insert(
                    entry,
                    DiffModel {
                        change: "changed",
                        parts: None,
                    },
                );
            }
        }
    }
    Ok(models)
}

impl Core {
    /// Diff project models (and parts of `.cadpad` models) against a Git ref
    /// when the project is in a Git repository, or against workspace history /
    /// recent modification time windows otherwise.
    pub async fn export_diff(&self, workspace: &str, base: Option<&str>) -> Result<Value> {
        let Ok(directory) = self.project_directory(workspace).await else {
            return Ok(empty_diff());
        };
        let requested = base.map(str::to_owned);
        let dir_for_git = directory.clone();
        let git_result = tokio::task::spawn_blocking(move || -> Result<Option<DiffResponse>> {
            let root = dir_for_git.canonicalize()?;
            let Some((toplevel, prefix)) = git_repo(&root) else {
                return Ok(None);
            };
            diff_git(&root, &toplevel, &prefix, requested.as_deref()).map(Some)
        })
        .await
        .map_err(|_| crate::Error::domain("IO_ERROR", "Could not compare project changes"))??;

        if let Some(response) = git_result {
            return Ok(serde_json::to_value(response)?);
        }

        // Non-Git fallback: workspace history + recent mtime windows.
        let root_ws = self
            .workspace_metadata(workspace)
            .await?
            .get(workspace)
            .and_then(|ws| ws.stored.model_parent.clone())
            .unwrap_or_else(|| workspace.to_owned());
        let all = self.workspace_metadata(&root_ws).await?;
        let stored = &all[&root_ws].stored;

        let mut walk: Vec<(String, String)> = Vec::new();
        let mut seen_fingerprints = BTreeSet::new();
        let mut cursor = Some(stored.current.as_str());
        while let Some(rev_id) = cursor {
            let Some(header) = stored.revisions.header(rev_id) else {
                break;
            };
            cursor = header.parent.as_deref();
            if seen_fingerprints.insert(header.input_fingerprint.clone()) {
                let entry = crate::projects::history_entry(stored, rev_id, header);
                let label = entry["label"]
                    .as_str()
                    .unwrap_or("Snapshot")
                    .to_owned();
                walk.push((rev_id.to_owned(), label));
                if walk.len() >= MAX_HISTORY {
                    break;
                }
            }
        }

        let mut bases = Vec::new();
        let mut valid_revs = BTreeSet::new();
        if let Some((opened_id, _)) = walk.last() {
            let id = format!("rev:{opened_id}");
            valid_revs.insert(opened_id.clone());
            bases.push(DiffBase {
                id,
                label: "Since opened".to_owned(),
                group: "history",
                detail: String::new(),
            });
            for (rev_id, label) in walk.iter().rev().skip(1).rev().take(MAX_HISTORY_EXTRA) {
                valid_revs.insert(rev_id.clone());
                bases.push(DiffBase {
                    id: format!("rev:{rev_id}"),
                    label: label.clone(),
                    group: "history",
                    detail: String::new(),
                });
            }
        }
        bases.extend(mtime_bases());

        let default_base = bases
            .first()
            .map(|item| item.id.clone())
            .unwrap_or_else(|| "mtime:24h".to_owned());
        let active_base = match base {
            Some(req) if mtime_window(req).is_some() => req.to_owned(),
            Some(req) if req.strip_prefix("rev:").is_some_and(|id| valid_revs.contains(id)) => {
                req.to_owned()
            }
            _ => default_base,
        };

        let models = if let Some(window) = mtime_window(&active_base) {
            tokio::task::spawn_blocking(move || -> Result<BTreeMap<String, DiffModel>> {
                diff_mtime(&directory.canonicalize()?, window)
            })
            .await
            .map_err(|_| crate::Error::domain("IO_ERROR", "Could not read file timestamps"))??
        } else if let Some(rev_id) = active_base.strip_prefix("rev:") {
            let base_inputs = stored.revisions.load(rev_id).await?.inputs.clone();
            drop(all);
            tokio::task::spawn_blocking(move || -> Result<BTreeMap<String, DiffModel>> {
                diff_revision(&directory.canonicalize()?, &base_inputs)
            })
            .await
            .map_err(|_| crate::Error::domain("IO_ERROR", "Could not compare snapshot"))??
        } else {
            BTreeMap::new()
        };

        Ok(serde_json::to_value(DiffResponse {
            mode: "history",
            base: Some(active_base),
            bases,
            models,
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn git_run(directory: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn box_doc(name: &str, height: f64, pos: [f64; 3], mirror: Option<&str>) -> String {
        let mut occ = json!({"id": "occ:body", "name": name, "part": "part:body", "position": pos});
        if let Some(plane) = mirror {
            occ["mirror"] = json!({"plane": plane, "offset": 0.0});
        }
        serde_json::to_string_pretty(&json!({
            "schema": "cadpad.native/1",
            "version": 1,
            "name": name,
            "units": "mm",
            "parts": [{"id": "part:body", "name": name, "features": [
                {"id": "feat:box", "kind": "box", "params": {"size": [10, 10, height]}}
            ]}],
            "occurrences": [occ]
        }))
        .unwrap()
    }

    #[test]
    fn parse_ls_tree_and_name_status_handle_prefix_and_renames() {
        let tree = b"100644 blob aaa111\tapp/parts/pin.cadpad\0100644 blob bbb222\tother/x.cadpad\0040000 tree ccc333\tapp/parts\0";
        let blobs = parse_ls_tree(tree, "app");
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs["parts/pin.cadpad"], "aaa111");

        let diff = b"R100\0app/a.cadpad\0app/b.cadpad\0R085\0app/c.cadpad\0app/d.cadpad\0M\0app/e.cadpad\0A\0app/f.cadpad\0D\0app/g.cadpad\0C100\0app/h.cadpad\0app/i.cadpad\0R100\0outside.cadpad\0app/from_out.cadpad\0R100\0app/to_out.cadpad\0outside2.cadpad\0M\0other.cadpad\0";
        let changes = parse_name_status(diff, "app");
        assert_eq!(changes.renames["b.cadpad"], "a.cadpad");
        assert!(!changes.modified.contains("b.cadpad"));
        assert_eq!(changes.renames["d.cadpad"], "c.cadpad");
        assert!(changes.modified.contains("d.cadpad"));
        assert!(changes.modified.contains("e.cadpad"));
        assert!(changes.added.contains("f.cadpad"));
        assert!(changes.deleted.contains("g.cadpad"));
        assert!(changes.added.contains("i.cadpad"));
        assert!(changes.added.contains("from_out.cadpad"));
        assert!(changes.deleted.contains("to_out.cadpad"));
        assert!(!changes.modified.contains("other.cadpad"));
    }

    #[test]
    fn mirrored_occurrences_follow_parent_chain() {
        let occ = |id: &str, parent: Option<&str>, mirror: Option<&str>| PlanOccurrence {
            id: id.into(),
            name: id.into(),
            part: "p".into(),
            parent: parent.map(str::to_owned),
            position: [0.0; 3],
            rotation: [0.0; 3],
            frame_rotation: [0.0; 3],
            mirror: mirror.map(str::to_owned),
            visible: true,
            color: None,
            fastener: None,
        };
        let list = vec![
            occ("group", None, Some("x")),
            occ("child", Some("group"), None),
            occ("twice", Some("group"), Some("y")),
            occ("plain", None, None),
        ];
        assert_eq!(
            mirrored_occurrences(&list),
            BTreeSet::from(["group".to_owned(), "child".to_owned()])
        );
    }

    #[test]
    fn diff_plans_ignores_moves_and_renames_and_tracks_hidden_parts() {
        let files_a = BTreeMap::from([("m.cadpad".to_owned(), box_doc("arm", 10.0, [0.0, 0.0, 0.0], None))]);
        let files_moved = BTreeMap::from([("m.cadpad".to_owned(), box_doc("left_arm", 10.0, [50.0, 0.0, 0.0], None))]);
        let files_mirrored = BTreeMap::from([("m.cadpad".to_owned(), box_doc("arm", 10.0, [0.0, 0.0, 0.0], Some("x")))]);
        let files_resized = BTreeMap::from([("m.cadpad".to_owned(), box_doc("arm", 20.0, [0.0, 0.0, 0.0], None))]);

        let pa = compile_plan("m.cadpad", &files_a, |_, _| None).unwrap();
        let pm = compile_plan("m.cadpad", &files_moved, |_, _| None).unwrap();
        let pr = compile_plan("m.cadpad", &files_mirrored, |_, _| None).unwrap();
        let ps = compile_plan("m.cadpad", &files_resized, |_, _| None).unwrap();

        let (change, parts) = diff_plans(Some(&pa), &pm);
        assert_eq!(change, None);
        assert_eq!(parts[0].instance_id, "left_arm");
        assert_eq!(parts[0].change, None);

        let (change, parts) = diff_plans(Some(&pa), &pr);
        assert_eq!(change, Some("changed"));
        assert_eq!(parts[0].change, Some("changed"));

        let (change, parts) = diff_plans(Some(&pa), &ps);
        assert_eq!(change, Some("changed"));
        assert_eq!(parts[0].change, Some("changed"));
    }

    #[test]
    fn diff_git_handles_unborn_refs_branches_tags_prefix_and_invalid_base() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().canonicalize().unwrap();
        let project = repo.join("cad");
        fs::create_dir_all(&project).unwrap();
        assert!(git_run(&repo, &["init", "-q"]));

        // Unborn repo.
        fs::write(project.join("box.cadpad"), box_doc("box", 10.0, [0.0; 3], None)).unwrap();
        let unborn = diff_git(&project, &repo, "cad", None).unwrap();
        assert_eq!(unborn.mode, "git");
        assert_eq!(unborn.base.as_deref(), Some("EMPTY"));
        assert_eq!(unborn.models["box.cadpad"].change, "new");

        // Initial commit + tag.
        assert!(git_run(&repo, &["add", "."]));
        assert!(git_run(&repo, &["commit", "-q", "-m", "initial"]));
        assert!(git_run(&repo, &["tag", "v1"]));

        // Branch with a change.
        assert!(git_run(&repo, &["checkout", "-q", "-b", "feature"]));
        fs::write(project.join("box.cadpad"), box_doc("box", 20.0, [0.0; 3], None)).unwrap();
        fs::write(repo.join("outside.cadpad"), box_doc("out", 5.0, [0.0; 3], None)).unwrap();
        assert!(git_run(&repo, &["add", "."]));
        assert!(git_run(&repo, &["commit", "-q", "-m", "taller box"]));

        // Clean against HEAD.
        let clean = diff_git(&project, &repo, "cad", None).unwrap();
        assert_eq!(clean.base.as_deref(), Some("HEAD"));
        assert!(clean.models.is_empty());
        assert!(clean.bases.iter().any(|b| b.id == "refs/tags/v1"));
        assert!(clean.bases.iter().any(|b| b.group == "commit"));

        // Invalid base falls back to HEAD.
        let fallback = diff_git(&project, &repo, "cad", Some("--evil")).unwrap();
        assert_eq!(fallback.base.as_deref(), Some("HEAD"));
        assert!(fallback.models.is_empty());

        // Compare against tag v1 -> sees the resized box, ignores outside.cadpad.
        let vs_tag = diff_git(&project, &repo, "cad", Some("refs/tags/v1")).unwrap();
        assert_eq!(vs_tag.base.as_deref(), Some("refs/tags/v1"));
        assert_eq!(vs_tag.models.len(), 1);
        assert_eq!(vs_tag.models["box.cadpad"].change, "changed");
        assert_eq!(
            vs_tag.models["box.cadpad"].parts.as_ref().unwrap()[0].change,
            Some("changed")
        );

        // Pure rename (R100) stays unchanged; untracked file is new.
        fs::rename(project.join("box.cadpad"), project.join("renamed.cadpad")).unwrap();
        fs::write(project.join("fresh.cadpad"), box_doc("fresh", 8.0, [0.0; 3], None)).unwrap();
        assert!(git_run(&repo, &["add", "cad/box.cadpad", "cad/renamed.cadpad"]));
        let working = diff_git(&project, &repo, "cad", None).unwrap();
        assert!(!working.models.contains_key("renamed.cadpad"));
        assert_eq!(working.models["fresh.cadpad"].change, "new");
    }

    #[test]
    fn diff_mtime_reports_recently_touched_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("part.cadpad"), box_doc("part", 10.0, [0.0; 3], None)).unwrap();
        let models = diff_mtime(&root, Duration::from_secs(3600)).unwrap();
        assert_eq!(models["part.cadpad"].change, "changed");
        assert!(models["part.cadpad"].parts.is_none());
    }
}
