use super::*;
use crate::{Core, Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Per-part internal data that is not part of the `get_project` contract and
/// can dwarf the rest of the payload on native assemblies (full history
/// lineage alone is often over a megabyte). Agents measure faces with
/// `inspect` and read lineage slices with `native_graph` instead.
const DERIVED_PART_FIELDS: [&str; 6] = [
    "mesh",
    "lineage",
    "feature_kinds",
    "face_areas",
    "face_perimeters",
    "face_curved_perimeters",
];

pub(super) fn strip_derived_part_data(project: &mut Value) {
    let Some(parts) = project["model"]["parts"].as_array_mut() else {
        return;
    };
    for part in parts {
        let Some(part) = part.as_object_mut() else {
            continue;
        };
        for field in DERIVED_PART_FIELDS {
            part.remove(field);
        }
        // One dense part can publish tens of thousands of face ids.
        if let Some(features) = part.remove("features") {
            let count = features.as_object().map_or(0, |features| features.len());
            part.insert("feature_count".into(), json!(count));
        }
    }
}

/// Names the features that exist, the ones like the requested name first.
fn unknown_feature(published: Option<&serde_json::Map<String, Value>>, name: &str) -> String {
    const SHOWN: usize = 12;
    let wanted = name.rsplit(':').next().unwrap_or(name);
    let mut names = published
        .into_iter()
        .flat_map(|features| features.keys())
        .map(String::as_str)
        .collect::<Vec<_>>();
    names.sort_by_key(|known| !known.contains(wanted));
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    format!(
        "Unknown feature `{name}` on this part. It has {}{}",
        if names.is_empty() {
            "no named features".to_owned()
        } else {
            names.join(", ")
        },
        if more > 0 {
            format!(" and {more} more; omit feature to list them")
        } else {
            String::new()
        }
    )
}

/// One page of a part's feature names, or of one feature's entity ids.
pub(super) fn feature_faces_page(
    part: &Value,
    args: ListFeatureFaces,
    offset: usize,
    limit: usize,
) -> Result<FeatureFacesReply> {
    let published = part["features"].as_object();
    let (total, features, entities) = match &args.feature {
        Some(name) => {
            let ids = published
                .and_then(|features| features.get(name))
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    Error::domain("INVALID_REQUEST", unknown_feature(published, name))
                })?;
            let page = ids
                .iter()
                .skip(offset)
                .take(limit)
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect();
            (ids.len(), None, Some(page))
        }
        None => {
            let page = published
                .into_iter()
                .flatten()
                .skip(offset)
                .take(limit)
                .map(|(name, ids)| FeatureSummary {
                    feature: name.clone(),
                    entity_count: ids.as_array().map_or(0, Vec::len),
                })
                .collect();
            (
                published.map_or(0, |features| features.len()),
                Some(page),
                None,
            )
        }
    };
    let next = offset.saturating_add(limit);
    Ok(FeatureFacesReply {
        revision: args.revision,
        instance_id: args.instance_id,
        feature: args.feature,
        total,
        next_offset: (next < total).then_some(next),
        features,
        entities,
    })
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
        if let Some(workspace) = arguments["workspace_id"].as_str() {
            self.check_version_tool(workspace, name)?;
        }
        match name {
            "list_model_versions" => {
                let args: ListModelVersions = parse(arguments)?;
                let limit = source_limit(
                    args.limit,
                    20,
                    crate::model_timeline::TIMELINE_LIMIT,
                    "limit",
                )?;
                Ok(json!(
                    self.list_model_versions(&args.workspace_id, args.path.as_deref(), limit)
                        .await?
                ))
            }
            "open_model_version" => {
                let args: OpenModelVersion = parse(arguments)?;
                Ok(json!(
                    self.inspect_model_version(
                        &args.workspace_id,
                        args.path.as_deref(),
                        &args.revision,
                        &context.actor,
                    )
                    .await?
                ))
            }
            "get_project" => {
                let args: GetProject = parse(arguments)?;
                match args.workspace_id {
                    Some(workspace) => {
                        let mut project = self.get_project(&workspace).await?;
                        strip_derived_part_data(&mut project);
                        if let Some(activity) = project["activity"].as_array_mut() {
                            if activity.len() > 20 {
                                activity.drain(..activity.len() - 20);
                            }
                            // Queued and running jobs store null diagnostics, and Job
                            // omits that key. Activity requires the field, so a missing
                            // or null value becomes an empty object before parsing.
                            // Sections are applied after this parse.
                            for job in activity {
                                let Some(object) = job.as_object_mut() else {
                                    continue;
                                };
                                let projected = match object.get("diagnostics") {
                                    Some(diagnostics) if !diagnostics.is_null() => json!({
                                        "code": diagnostics["code"],
                                        "message": diagnostics["message"]
                                    }),
                                    _ => json!({}),
                                };
                                object.insert("diagnostics".into(), projected);
                            }
                        }
                        let mut project: crate::project_result::Project =
                            serde_json::from_value(project)?;
                        let sections = args.sections.unwrap_or_default();
                        let has = |section: ProjectSection| sections.contains(&section);
                        if !has(ProjectSection::Full) {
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
                        if has(ProjectSection::Catalog) {
                            project.catalog =
                                Some(self.list_project_models(&workspace).await?.models);
                        }
                        Ok(json!(project))
                    }
                    None => Ok(json!(crate::project_result::WorkspaceListing {
                        workspaces: self.workspace_listing().await,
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
            "point_out" => self.point_out(&context.actor, parse(arguments)?).await,
            "find_connections" => self.find_connections(parse(arguments)?).await,
            "show_motion" => self.show_motion(&context.actor, parse(arguments)?).await,
            "view_attachments" => {
                let args: crate::attachments::ViewAttachments = parse(arguments)?;
                Ok(serde_json::to_value(self.view_attachments(args)?)?)
            }
            "redraw_canvas" => {
                let args: crate::views::RedrawCanvas = parse(arguments)?;
                self.redraw_canvas(&context.actor, args).await
            }
            "open_model" => {
                let args: crate::views::OpenModel = parse(arguments)?;
                self.open_model(&context.actor, args).await
            }
            "open_export_dialog" => {
                let args: crate::views::OpenExportDialog = parse(arguments)?;
                self.open_export_dialog(&context.actor, args).await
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
                const MAX_UNPAGED_SOURCE: usize = 8 * 1024;
                let args: ReadSource = parse(arguments)?;
                let file = self
                    .source_content(&args.workspace_id, &args.version, &args.path)
                    .await?;
                let no_page_args = args.start_line.is_none()
                    && args.max_lines.is_none()
                    && args.byte_offset.is_none();
                if name == "read_source"
                    && no_page_args
                    && (args.paged == Some(false)
                        || (args.paged.is_none() && file.source.len() <= MAX_UNPAGED_SOURCE))
                {
                    return Ok(json!(SourceReply::Full(file)));
                }
                let start = source_limit(args.start_line, 1, usize::MAX, "start_line")?;
                let limit = source_limit(args.max_lines, 80, 200, "max_lines")?;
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
            "create_native_model" => {
                let args: CreateNativeModelArgs = parse(arguments)?;
                if !crate::native::project::is_native_path(&args.path) {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "New native models must end in .cadpad",
                    ));
                }
                // Title and description go into the file as it is created: native documents
                // must be edited through typed native edits afterwards.
                self.create_native_file(
                    &args.workspace_id,
                    &args.path,
                    args.name,
                    args.description,
                    args.based_on,
                    "local-user",
                )
                .await
                .map_err(|error| {
                    if matches!(&error, Error::Domain { message, .. } if message == "Destination already exists") {
                        Error::domain(
                            "INVALID_REQUEST",
                            format!(
                                "{} already exists; call open_native_model with this path to edit it",
                                args.path
                            ),
                        )
                    } else {
                        error
                    }
                })?;
                self.open_native_model_reply(&args.workspace_id, &args.path, &context.actor)
                    .await
                    .map_err(|error| match error {
                        Error::Domain { code, message, details } => Error::Domain {
                            code,
                            message: format!(
                                "{} was created but could not be opened: {message}. Call open_native_model with this path to retry",
                                args.path
                            ),
                            details,
                        },
                        other => other,
                    })
            }
            "open_native_model" => {
                let args: OpenNativeModelArgs = parse(arguments)?;
                if !crate::native::project::is_native_path(&args.path) {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "Native models end in .cadpad; use open_model to show an STL or STEP file",
                    ));
                }
                self.open_native_model_reply(&args.workspace_id, &args.path, &context.actor)
                    .await
            }
            "native_schema" => {
                let args: NativeSchemaArgs = parse(arguments)?;
                native_schema_reply(args.operation.as_deref(), args.section.as_deref(), args.edit.as_deref())
            }
            "get_native_document" => {
                let args: NativeDocumentArgs = parse(arguments)?;
                let filter = crate::projects::NativeReadFilter {
                    parameter: args.parameter,
                    feature: args.feature,
                    occurrence: args.occurrence,
                    selection: args
                        .selection
                        .unwrap_or_default()
                        .into_iter()
                        .map(|entity| entity.instance_id)
                        .collect(),
                    diagnostics: args.diagnostics.unwrap_or(false),
                };
                let mut reply = self
                    .native_document_targeted(&args.workspace_id, &args.revision, &filter)
                    .await?;
                if !args.plan.unwrap_or(false)
                    && let Some(reply) = reply.as_object_mut()
                {
                    reply.remove("plan");
                }
                Ok(reply)
            }
            "native_graph" => {
                let args: NativeGraphArgs = parse(arguments)?;
                let filter = crate::projects::NativeReadFilter {
                    parameter: args.parameter,
                    feature: args.feature,
                    occurrence: args.occurrence,
                    selection: args
                        .selection
                        .unwrap_or_default()
                        .into_iter()
                        .map(|entity| entity.instance_id)
                        .collect(),
                    diagnostics: args.diagnostics.unwrap_or(false),
                };
                let offset = args.offset.unwrap_or(0);
                let limit = args.limit.unwrap_or(100);
                self.native_graph_targeted(
                    &args.workspace_id,
                    &args.revision,
                    offset,
                    limit,
                    &filter,
                )
                .await
            }
            "edit_native" => {
                let args: EditNativeArgs = parse(arguments)?;
                let wait_ms = job_wait_ms(args.wait_ms)?;
                let edit = parse_edit(args.edit)?;
                if !generation_enabled() && crate::tools::edit_uses_generation(&edit) {
                    return Err(Error::domain(
                        "CAPABILITY_DISABLED",
                        "Script generation is disabled. Native documents, source and the last valid revision remain readable; ordinary typed edits still work.",
                    ));
                }
                let (draft, preview, mut job) = self
                    .edit_native_on(
                        &args.workspace_id,
                        &args.revision,
                        args.draft_id.as_deref(),
                        args.document_digest.as_deref(),
                        edit,
                        args.build.unwrap_or(false),
                        &context.actor,
                    )
                    .await?;
                if let Some(job) = &mut job {
                    if wait_ms > 0 {
                        *job = self
                            .wait_job(
                                &args.workspace_id,
                                &job.id,
                                std::time::Duration::from_millis(wait_ms),
                                &context.actor,
                            )
                            .await?;
                    }
                    project_job_diagnostics(job, None);
                }
                let source = &draft.inputs.files[&draft.inputs.entry_point];
                let document = serde_json::from_str::<Value>(source).ok();
                let (affected_instances, affected_dimensions) =
                    edit_impact(&preview.compiled, &preview.changes, document.as_ref());
                let mut reply = json!({
                    "draft_id": draft.id,
                    "revision": args.revision,
                    "document_digest": preview.digest,
                    "changes": preview.changes,
                    "affected_instances": affected_instances,
                    "affected_dimensions": affected_dimensions,
                });
                if let Some(linked) = &preview.linked_files {
                    reply["linked_files"] = json!(linked);
                }
                if let Some(job) = job {
                    // A build that did not save leaves the file as it was.
                    let unsaved = matches!(
                        job.state,
                        crate::JobState::Failed | crate::JobState::Cancelled
                    );
                    let content = (!unsaved).then(|| source.clone());
                    if let Some(used_by) = self.component_used_by(&args.workspace_id, content).await
                    {
                        reply["used_by"] = json!(used_by);
                    }
                    reply["job"] = json!(job);
                }
                if args.include_preview.unwrap_or(false) {
                    reply["document"] = document.unwrap_or(Value::Null);
                    reply["plan"] = json!(preview.compiled.plan);
                }
                Ok(reply)
            }
            "author_generator" => {
                let args: AuthorGeneratorArgs = parse(arguments)?;
                if !generation_enabled() {
                    return Err(Error::domain(
                        "CAPABILITY_DISABLED",
                        "Script generation is disabled. Native documents, source and the last valid revision remain readable; ordinary typed edits still work.",
                    ));
                }
                let wait_ms = job_wait_ms(args.wait_ms)?;
                let bindings: BTreeMap<_, _> = args
                    .inputs
                    .into_iter()
                    .map(|(name, binding)| (name, binding.into()))
                    .collect();
                let (mut reply, mut job) = self
                    .author_generator(
                        &args.workspace_id,
                        &args.revision,
                        args.draft_id.as_deref(),
                        args.document_digest.as_deref(),
                        &args.name,
                        &args.source,
                        bindings,
                        args.outputs,
                        args.description.as_deref(),
                        args.part.as_deref(),
                        args.feature_id.as_deref(),
                        args.attach.unwrap_or(true),
                        args.build.unwrap_or(false),
                        &context.actor,
                    )
                    .await?;
                if let Some(job_value) = &mut job {
                    if wait_ms > 0 {
                        *job_value = self
                            .wait_job(
                                &args.workspace_id,
                                &job_value.id,
                                std::time::Duration::from_millis(wait_ms),
                                &context.actor,
                            )
                            .await?;
                    }
                    project_job_diagnostics(job_value, None);
                    reply["job"] = json!(job_value);
                }
                Ok(reply)
            }
            "move_file" => Ok(json!(
                self.move_project_file(parse(arguments)?, &context.actor)
                    .await?
            )),
            "create_directory" => {
                // For agents this is "ensure the folder exists": an existing
                // directory is success, so retries and nested paths never stall.
                let args: crate::project_files::CreateDirectory = parse(arguments)?;
                let (workspace, path) = (args.workspace_id.clone(), args.path.clone());
                match self.create_project_directory(args, &context.actor).await {
                    Ok(created) => Ok(json!(created)),
                    Err(error) if matches!(&error, Error::Domain { message, .. } if message == "Destination already exists") =>
                    {
                        let root = self.project_directory(&workspace).await?;
                        let existing = crate::portable::checked_path(&root.canonicalize()?, &path)?;
                        if existing.is_dir() {
                            Ok(json!({"workspace_id": workspace, "path": path}))
                        } else {
                            Err(error)
                        }
                    }
                    Err(error) => Err(error),
                }
            }
            "build" => {
                let args: Build = parse(arguments)?;
                let wait_ms = job_wait_ms(args.wait_ms)?;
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
                if job.state == crate::JobState::Succeeded
                    && let Some(extra) = self
                        .reconcile_reply(&args.workspace_id, job.created_at)
                        .await
                {
                    // Merges of builder changes into edited STLs this build
                    // caused: known now, or still running (get_project shows
                    // them as builder_status when they finish).
                    if !job.diagnostics.is_object() {
                        job.diagnostics = json!({});
                    }
                    for (key, value) in extra.as_object().into_iter().flatten() {
                        job.diagnostics[key] = value.clone();
                    }
                }
                Ok(json!(job))
            }
            "transform_mesh" => {
                let args: crate::mesh_ops::TransformMesh = parse(arguments)?;
                Ok(json!(self.transform_mesh(&context.actor, args).await?))
            }
            "stage_mesh_edit" => {
                let args: crate::mesh_ops::StageMeshEdit = parse(arguments)?;
                Ok(json!(self.stage_mesh_edit(&context.actor, args).await?))
            }
            "round_mesh_corner" => {
                let args: crate::mesh_ops::RoundMeshCorner = parse(arguments)?;
                Ok(json!(self.round_mesh_corner(&context.actor, args).await?))
            }
            "repair_mesh_folds" => {
                let args: crate::mesh_ops::RepairMeshFolds = parse(arguments)?;
                Ok(json!(self.repair_mesh_folds(&context.actor, args).await?))
            }
            "move_mesh_edge" => {
                let args: crate::mesh_ops::MoveMeshEdge = parse(arguments)?;
                Ok(json!(self.move_mesh_edge(&context.actor, args).await?))
            }
            "remove_mesh_step" => {
                let args: crate::mesh_ops::RemoveMeshStep = parse(arguments)?;
                Ok(json!(self.remove_mesh_step(&context.actor, args).await?))
            }
            "extend_mesh_face" => {
                let args: crate::mesh_ops::ExtendMeshFace = parse(arguments)?;
                Ok(json!(self.extend_mesh_face(&context.actor, args).await?))
            }
            "make_mesh_flush" => {
                let args: crate::mesh_ops::MakeMeshFlush = parse(arguments)?;
                Ok(json!(self.make_mesh_flush(&context.actor, args).await?))
            }
            "replace_mesh_original" => {
                let args: crate::mesh_ops::ReplaceMeshOriginal = parse(arguments)?;
                Ok(json!(
                    self.replace_mesh_original(&context.actor, args).await?
                ))
            }
            "replace_model" => {
                let args: ReplaceModel = parse(arguments)?;
                let wait_ms = job_wait_ms(args.wait_ms)?;
                let builder = model_builder(&args.entry, args.builder.as_deref())?;
                if builder != "$file" && builder != "$native" {
                    return Err(crate::legacy_python_error());
                }
                let section =
                    selected_mesh_section(self, &args.workspace_id, &args.expected_base_revision)
                        .await;
                let mut job = self
                    .work_on_project_builder(
                        &args.workspace_id,
                        &args.expected_base_revision,
                        &args.entry,
                        &builder,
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
                let section_check =
                    section_check_after(self, &args.workspace_id, &job, section).await;
                Ok(json!(ReplaceModelReply { job, section_check }))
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
                let wait_ms = job_wait_ms(args.wait_ms)?;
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
                if args.entities.len() > MAX_INSPECT_ENTITIES {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        format!(
                            "inspect accepts at most {MAX_INSPECT_ENTITIES} entities per request"
                        ),
                    ));
                }
                let include_local_context =
                    args.local_context.unwrap_or(false) && args.entities.len() > 1;
                let mut payload = serde_json::to_value(&args)?;
                payload.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                payload.as_object_mut().unwrap().remove("local_context");
                let mut result = self
                    .query_as_actor(
                        &context.actor,
                        &args.workspace_id,
                        &args.revision,
                        "inspect",
                        payload,
                    )
                    .await?;
                {
                    let workspaces = self.workspace(&args.workspace_id).await?;
                    if let Some(workspace) = workspaces.get(&args.workspace_id)
                        && workspace.stored.current == args.revision
                    {
                        let model = workspace.stored.current_revision().model.clone();
                        enrich_inspection_entities(&mut result, &model, &args.revision);
                    }
                }
                let mut reply: crate::geometry::InspectionReply = serde_json::from_value(result)?;
                if include_local_context {
                    let mut local = crate::geometry::local_context(&args.entities, &reply);
                    let adjacency = self
                        .display_face_adjacencies(&args.workspace_id, &args.entities)
                        .await;
                    for pick in &mut local.picks {
                        if let Some(neighbors) = adjacency.get(&(
                            pick.reference.instance_id.clone(),
                            pick.reference.entity_id.clone(),
                        )) {
                            match neighbors {
                                Ok(neighbors) => pick.adjacent_faces = neighbors.clone(),
                                Err(reason) => pick.adjacency_note = Some(reason.clone()),
                            }
                        }
                    }
                    reply.local_context = Some(local);
                }
                reply.builder_status = {
                    let workspaces = self.workspace(&args.workspace_id).await?;
                    let stored = &workspaces[&args.workspace_id].stored;
                    self.builder_status_of(
                        &args.workspace_id,
                        &stored.current_revision().inputs,
                        stored.project_directory(),
                    )
                    .filter(|_| stored.current == args.revision)
                };
                let tolerance_mm =
                    if matches!(reply.context.accuracy, crate::geometry::Accuracy::Exact) {
                        1.0e-6
                    } else {
                        0.025
                    };
                let mut value = serde_json::to_value(&reply)?;
                value["tolerance_mm"] = json!(tolerance_mm);
                value["measured"] = json!(true);
                value["hypotheses"] = json!([]);
                if args.query.as_deref() == Some("section") {
                    value["section_measurements"] =
                        json!(section_measurements(&reply, tolerance_mm));
                }
                Ok(value)
            }
            "resolve_builder_change" => {
                let args: crate::mesh_reconcile::ResolveBuilderChange = parse(arguments)?;
                Ok(json!(
                    self.resolve_builder_change(&context.actor, args).await?
                ))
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
            "list_feature_faces" => {
                let args: ListFeatureFaces = parse(arguments)?;
                let offset = args.offset.unwrap_or(0);
                let limit = source_limit(args.limit, 100, 500, "limit")?;
                let _memory = self.pin_workspace(&args.workspace_id).await?;
                let workspaces = self.workspace(&args.workspace_id).await?;
                let current = workspaces[&args.workspace_id].stored.current_revision();
                if current.id != args.revision {
                    return Err(Error::domain(
                        "STALE_ENTITY",
                        "Feature faces require the current revision",
                    ));
                }
                let part = current.model["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|part| part["instance_id"] == args.instance_id)
                    .ok_or_else(|| Error::domain("STALE_ENTITY", "Unknown part instance"))?;
                Ok(json!(feature_faces_page(part, args, offset, limit)?))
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
                let produced_by = asset_path.as_deref().and_then(|path| {
                    workspaces[&args.workspace_id]
                        .stored
                        .project
                        .as_ref()
                        .and_then(|binding| crate::mesh_source::lookup(&binding.directory, path))
                });
                drop(workspaces);
                let component_source = self
                    .component_source(&args.workspace_id, &args.revision, &args.instance_id, &[])
                    .await?;
                Ok(json!(PartSourceTrace {
                    revision: args.revision,
                    instance_id: args.instance_id,
                    publication,
                    asset_path,
                    produced_by,
                    component_source,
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
                let args: crate::motion::CheckInterference =
                    parse(arguments).map_err(|error| {
                        Error::domain(
                            error.code(),
                            format!(
                                "{error}. Send {{workspace_id, revision, pose_version, pairs}}, with each pair an array of two instance_id strings: \"pairs\": [[\"frame\", \"gear\"]]"
                            ),
                        )
                    })?;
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
                let mut value = json!(reply);
                value["exchange_metadata"] =
                    crate::native::publication::exchange_metadata(args.format.as_str());
                Ok(value)
            }
            "export_stl" => {
                let mut value = json!(
                    self.export_stl_files(parse(arguments)?, &context.actor)
                        .await?
                );
                value["exchange_metadata"] = crate::native::publication::exchange_metadata("STL");
                Ok(value)
            }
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
            "redo" => {
                let args: Redo = parse(arguments)?;
                Ok(json!(
                    self.redo(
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

fn job_wait_ms(wait_ms: Option<u64>) -> Result<u64> {
    let wait_ms = wait_ms.unwrap_or(DEFAULT_JOB_WAIT_MS);
    if wait_ms > MAX_JOB_WAIT_MS {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "wait_ms must be between 0 and 30000",
        ));
    }
    Ok(wait_ms)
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
    } else if include_logs.is_none()
        && let Some(details) = diagnostics
            .get_mut("details")
            .and_then(Value::as_object_mut)
        && let Some(logs) = details.get("logs").and_then(Value::as_str)
        && logs.len() > 2048
    {
        let bytes = logs.len();
        let start = logs.ceil_char_boundary(bytes - 2048);
        let tail = logs[start..].to_owned();
        details.insert("logs".into(), Value::String(tail));
        details.insert("logs_bytes".into(), json!(bytes));
        details.insert("logs_truncated".into(), json!(true));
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

/// Read one typed edit. Some models send the object as a JSON string; that is
/// unambiguous, so it is read as the object it contains.
pub(super) fn parse_edit(edit: Value) -> Result<crate::native::Edit> {
    let edit = match edit {
        Value::String(text) => serde_json::from_str(&text).map_err(|error| {
            Error::domain(
                "INVALID_EDIT",
                format!("Typed native edit must be a JSON object, but a string that is not valid JSON was sent: {error}"),
            )
        })?,
        edit => edit,
    };
    crate::native::Edit::deserialize(&edit).map_err(|error| {
        let error = error.to_string();
        let hint = if let Some(problem) = missing_kind(&edit) {
            format!(". {problem}")
        } else if error.contains("ExprValue") {
            ". A parameter value is a plain number (mm or rad) or an expression string such as \"width / 2\"; units and bounds belong to add_parameter's parameter object".to_string()
        } else if error.contains("expected `name` or `parameter`") {
            ". add_parameter takes {name, parameter:{value or expression, unit, minimum, maximum, description}}; everything except name goes inside parameter".to_string()
        } else {
            misplaced_edit_field(&edit)
                .map(|problem| format!(". {problem}"))
                .unwrap_or_default()
        };
        Error::domain(
            "INVALID_EDIT",
            format!("Typed native edit is malformed: {error}{hint}"),
        )
    })
}

/// Where an edit, or the feature it adds, lacks its `kind`.
fn missing_kind(edit: &Value) -> Option<String> {
    let object = edit.as_object()?;
    match object.get("kind").and_then(Value::as_str) {
        None => Some(
            "Name the edit in `kind` beside its fields, such as {\"kind\":\"update_feature\",\"part\":\"part:plate\",\"feature\":\"feat:hole\",\"params\":{\"diameter\":8}}"
                .to_owned(),
        ),
        Some("batch") => object
            .get("edits")?
            .as_array()?
            .iter()
            .enumerate()
            .find_map(|(index, inner)| {
                missing_kind(inner).map(|problem| format!("edits[{index}]: {problem}"))
            }),
        Some("add_feature") => {
            let feature = object.get("feature")?.as_object()?;
            (!feature.contains_key("kind")).then(|| {
                "`feature` in add_feature needs its own `kind`, such as {\"id\":\"feat:hole\",\"kind\":\"hole\",\"params\":{...}}; native_schema lists the kinds"
                    .to_owned()
            })
        }
        Some(_) => None,
    }
}

/// The first field of a typed edit that holds the wrong JSON type, described
/// as a hint. Covers the ID fields per edit kind and the occurrence object.
fn misplaced_edit_field(edit: &Value) -> Option<String> {
    let kind = edit.get("kind")?.as_str()?;
    if kind == "batch" {
        return edit
            .get("edits")?
            .as_array()?
            .iter()
            .enumerate()
            .find_map(|(index, inner)| {
                misplaced_edit_field(inner).map(|problem| format!("edits[{index}]: {problem}"))
            });
    }
    if kind == "add_occurrence" || kind == "update_occurrence" {
        return occurrence_problem(kind, edit.get("occurrence")?);
    }
    let fields: &[&str] = match kind {
        "remove_occurrence" => &["occurrence"],
        "duplicate_occurrence" => &["occurrence", "id", "name"],
        "make_independent" => &["occurrence", "new_part", "new_name"],
        "add_feature" => &["part"],
        "update_feature" | "remove_feature" | "suppress_feature" | "reorder_feature"
        | "detach_generator" => &["part", "feature"],
        "rename_part" => &["part", "name"],
        "remove_part" | "set_part_material" => &["part"],
        "duplicate_part" => &["part", "id", "name", "occurrence", "occurrence_name"],
        "set_reference" => &["part"],
        "set_part_parameter" => &["part", "parameter"],
        "set_parameter" | "add_parameter" | "remove_parameter" | "set_generator"
        | "remove_generator" | "set_material" => &["name"],
        _ => return None,
    };
    fields.iter().find_map(|field| {
        let value = edit.get(*field)?;
        (!value.is_string()).then(|| {
            format!(
                "`{field}` in {kind} must be an ID string, not {}",
                json_type(value)
            )
        })
    })
}

/// Checks the occurrence object of add_occurrence or update_occurrence.
fn occurrence_problem(kind: &str, occurrence: &Value) -> Option<String> {
    if occurrence.is_string() {
        return Some(format!(
            "`occurrence` in {kind} must be the full occurrence object from get_native_document, not an ID string"
        ));
    }
    let object = occurrence.as_object()?;
    [
        ("id", false),
        ("name", false),
        ("part", false),
        ("parent", true),
        ("frame", true),
    ]
    .into_iter()
    .find_map(|(field, nullable)| {
        let value = object.get(field)?;
        let ok = value.is_string() || (nullable && value.is_null());
        (!ok).then(|| {
            let allowed = if nullable { "a string or null" } else { "a string" };
            format!(
                "`occurrence.{field}` in {kind} must be {allowed}, not {}",
                json_type(value)
            )
        })
    })
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// The builder id that opens a project model, checked against its file type.
pub(crate) fn model_builder(entry: &str, builder: Option<&str>) -> Result<String> {
    crate::portable::relative(entry)?;
    // A native file is always one model, whatever builder was named.
    if crate::native::project::is_native_path(entry) {
        return Ok("$native".into());
    }
    let builder = match builder.map(str::trim).filter(|value| !value.is_empty()) {
        Some(builder) => builder.to_string(),
        None if crate::portable::model_file_format(entry).is_some() => "$file".into(),
        None => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Only .cadpad, STL and STEP models can be opened; Cadpad no longer runs Python",
            ));
        }
    };
    if builder.is_empty()
        || builder.len() > 128
        || builder.contains(['/', '\\'])
        || builder.chars().any(char::is_control)
    {
        return Err(Error::domain("INVALID_REQUEST", "Invalid builder id"));
    }
    if builder == "$file" && crate::portable::model_file_format(entry).is_none() {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "Only STL and STEP files open with builder $file",
        ));
    }
    if builder != "$file" && !entry.to_ascii_lowercase().ends_with(".py") {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "A Python model path has to end in .py",
        ));
    }
    Ok(builder)
}

enum SectionExtent {
    Measured(f64),
    OutsideSpan,
    Unmeasured,
}

/// The selected mesh face's round section, measured before the workspace is
/// retargeted. Absent when the open model is not an STL or no face is selected.
async fn selected_mesh_section(
    core: &Core,
    workspace: &str,
    revision: &str,
) -> Option<crate::geometry::MeshSection> {
    let selection: crate::geometry::SelectionReply =
        serde_json::from_value(core.get_selection(workspace).await.ok()?).ok()?;
    if selection.revision != revision || selection.expired {
        return None;
    }
    let face = selection
        .entities
        .iter()
        .find(|entity| entity.revision == revision && entity.entity_id.starts_with("face:"))?;
    let index = face.entity_id.strip_prefix("face:")?.parse().ok()?;
    let model = {
        let workspaces = core.workspace(workspace).await.ok()?;
        let stored = &workspaces.get(workspace)?.stored;
        if stored.current != revision {
            return None;
        }
        stored.current_revision().model.clone()
    };
    if !crate::stl_model::is_mesh(&model) {
        return None;
    }
    let part = model["parts"]
        .as_array()?
        .iter()
        .find(|part| part["instance_id"].as_str() == Some(face.instance_id.as_str()))?;
    let buffers = &part["mesh"]["buffers"];
    let vertices_handle = buffers["vertices"]["handle"].as_str()?;
    let counts_handle = buffers["triangles_per_face"]["handle"].as_str()?;
    let (vertices, counts) = tokio::try_join!(
        core.read_artifact(workspace, revision, vertices_handle),
        core.read_artifact(workspace, revision, counts_handle),
    )
    .ok()?;
    let (all, face_tris) = stl_face_triangles(&vertices, &counts, index)?;
    crate::mesh_reading::read_face(&all, &face_tris).section
}

async fn section_check_after(
    core: &Core,
    workspace: &str,
    job: &crate::Job,
    section: Option<crate::geometry::MeshSection>,
) -> Option<SectionCheck> {
    let section = section?;
    let (after, note) = if job.state == crate::JobState::Succeeded {
        if let Some(revision) = job.resulting_revision.as_deref() {
            match committed_extent(core, workspace, revision, &section).await {
                SectionExtent::Measured(extent) => (
                    Some(extent),
                    "Extent along the selected face normal inside its axial span, before and after. before_extent_mm is the open mesh; after_extent_mm is the committed model.",
                ),
                SectionExtent::OutsideSpan => (
                    None,
                    "The committed model has no vertices inside the selected face's axial span, so after_extent_mm is absent. before_extent_mm is the open mesh along that normal.",
                ),
                SectionExtent::Unmeasured => (
                    None,
                    "The committed model could not be measured, so after_extent_mm is absent. before_extent_mm is the open mesh along the selected face normal inside its axial span.",
                ),
            }
        } else {
            (
                None,
                "The build did not commit a new revision. before_extent_mm is how far the open mesh extended along the selected face normal inside its axial span.",
            )
        }
    } else {
        (
            None,
            "The build did not commit a new revision. before_extent_mm is how far the open mesh extended along the selected face normal inside its axial span.",
        )
    };
    Some(SectionCheck {
        before_extent_mm: section.extent_mm,
        after_extent_mm: after,
        normal: section.normal,
        note: note.into(),
    })
}

async fn committed_extent(
    core: &Core,
    workspace: &str,
    revision: &str,
    section: &crate::geometry::MeshSection,
) -> SectionExtent {
    let model = {
        let Ok(workspaces) = core.workspace(workspace).await else {
            return SectionExtent::Unmeasured;
        };
        let Some(stored) = workspaces.get(workspace).map(|ws| &ws.stored) else {
            return SectionExtent::Unmeasured;
        };
        if stored.current == revision {
            stored.current_revision().model.clone()
        } else {
            match stored.revisions.load(revision).await {
                Ok(loaded) => loaded.model.clone(),
                Err(_) => return SectionExtent::Unmeasured,
            }
        }
    };
    let Some(parts) = model["parts"].as_array() else {
        return SectionExtent::Unmeasured;
    };
    let mut points = Vec::new();
    let mut read_any = false;
    for part in parts {
        let Some(handle) = part["mesh"]["buffers"]["vertices"]["handle"].as_str() else {
            continue;
        };
        let Ok(bytes) = core
            .read_revision_artifact(workspace, revision, handle)
            .await
        else {
            continue;
        };
        read_any = true;
        points.extend(xyz_points(&bytes, part_offset(part)));
    }
    if !read_any {
        return SectionExtent::Unmeasured;
    }
    match crate::mesh_reading::extent_in_section(&points, section) {
        Some(extent) => SectionExtent::Measured(extent),
        None => SectionExtent::OutsideSpan,
    }
}

fn part_offset(part: &Value) -> glam::DVec3 {
    let at = part["position"].as_array();
    let coordinate = |index: usize| {
        at.and_then(|values| values.get(index))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    glam::DVec3::new(coordinate(0), coordinate(1), coordinate(2))
}

fn xyz_points(bytes: &[u8], offset: glam::DVec3) -> Vec<glam::DVec3> {
    bytes
        .chunks_exact(12)
        .map(|chunk| {
            let coordinate = |index: usize| {
                f32::from_le_bytes(chunk[index..index + 4].try_into().unwrap()) as f64
            };
            glam::DVec3::new(coordinate(0), coordinate(4), coordinate(8)) + offset
        })
        .collect()
}

pub(super) fn stl_face_triangles(
    vertices: &[u8],
    counts: &[u8],
    index: usize,
) -> Option<(Vec<[glam::DVec3; 3]>, Vec<[glam::DVec3; 3]>)> {
    if !counts.len().is_multiple_of(4) {
        return None;
    }
    let mut spans = vec![0usize];
    for count in counts.chunks_exact(4) {
        let count = u32::from_le_bytes(count.try_into().ok()?) as usize;
        spans.push(spans.last().copied()? + count);
    }
    let end = *spans.last()?;
    if end.checked_mul(36)? != vertices.len() || index + 1 >= spans.len() {
        return None;
    }
    let decode = |bytes: &[u8]| -> Option<Vec<[glam::DVec3; 3]>> {
        if !bytes.len().is_multiple_of(36) {
            return None;
        }
        Some(
            bytes
                .chunks_exact(36)
                .map(|triangle| {
                    std::array::from_fn(|corner| {
                        let offset = corner * 12;
                        glam::DVec3::new(
                            f32::from_le_bytes(triangle[offset..offset + 4].try_into().unwrap())
                                as f64,
                            f32::from_le_bytes(triangle[offset + 4..offset + 8].try_into().unwrap())
                                as f64,
                            f32::from_le_bytes(
                                triangle[offset + 8..offset + 12].try_into().unwrap(),
                            ) as f64,
                        )
                    })
                })
                .collect(),
        )
    };
    Some((
        decode(vertices)?,
        decode(&vertices[spans[index] * 36..spans[index + 1] * 36])?,
    ))
}

/// Opening a model replies with its whole document up to this many bytes;
/// larger documents return a compact outline instead.
const MAX_OPENED_DOCUMENT: usize = 2 * 1024;

/// What a document contains, by the IDs that reads and edits take.
pub(super) fn document_outline(document: &Value) -> Value {
    let named = |item: &Value, keys: &[&str]| {
        let mut kept = serde_json::Map::new();
        for key in keys {
            let empty = match &item[*key] {
                Value::Null => true,
                Value::Array(items) => items.is_empty(),
                Value::Bool(value) => *value == (*key == "visible"),
                _ => false,
            };
            if !empty {
                kept.insert((*key).to_owned(), item[*key].clone());
            }
        }
        kept
    };
    let text = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    let mut outline = named(document, &["name", "description", "units"]);
    let parameters: serde_json::Map<String, Value> = document["parameters"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, parameter)| {
            let value = ["expression", "value"]
                .iter()
                .map(|key| &parameter[*key])
                .find(|value| !value.is_null())
                .map_or_else(String::new, text);
            let unit = parameter["unit"].as_str().unwrap_or_default();
            (name.clone(), json!(format!("{value} {unit}").trim()))
        })
        .collect();
    outline.insert("parameters".into(), Value::Object(parameters));
    let parts: Vec<Value> = document["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|part| {
            let mut kept = named(part, &["id", "name", "material", "link"]);
            let features: Vec<String> = part["features"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|feature| {
                    let mut line = text(&feature["id"]);
                    for key in ["kind", "operation"] {
                        if let Some(word) = feature[key].as_str() {
                            line.push(' ');
                            line.push_str(word);
                        }
                    }
                    if feature["suppressed"] == true {
                        line.push_str(" (suppressed)");
                    }
                    line
                })
                .collect();
            kept.insert("features".into(), json!(features));
            Value::Object(kept)
        })
        .collect();
    outline.insert("parts".into(), json!(parts));
    let occurrences: Vec<Value> = document["occurrences"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| Value::Object(named(item, &["id", "part", "position", "rotation", "visible"])))
        .collect();
    outline.insert("occurrences".into(), json!(occurrences));
    // Mates, joints, generators and the rest: that they exist, and their IDs.
    let mut other = serde_json::Map::new();
    for (key, value) in document.as_object().into_iter().flatten() {
        if outline.contains_key(key) || matches!(key.as_str(), "schema" | "version") {
            continue;
        }
        let ids: Vec<Value> = match value {
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    ["id", "name"]
                        .iter()
                        .map(|key| &item[*key])
                        .find(|id| id.is_string())
                        .cloned()
                        .unwrap_or(json!(index))
                })
                .collect(),
            Value::Object(items) => items.keys().map(|id| json!(id)).collect(),
            _ => continue,
        };
        if !ids.is_empty() {
            other.insert(key.clone(), json!(ids));
        }
    }
    if !other.is_empty() {
        outline.insert("also_has".into(), Value::Object(other));
    }
    Value::Object(outline)
}

impl Core {
    /// Open (or reuse) the model workspace of a project `.cadpad` file and return what
    /// `edit_native` needs: its workspace, revision, digest and document.
    async fn open_native_model_reply(
        &self,
        project_workspace: &str,
        path: &str,
        actor: &str,
    ) -> Result<Value> {
        let project_rev = self.get_project(project_workspace).await?["revision"]
            .as_str()
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Missing project revision"))?
            .to_owned();
        let (model_ws, job) = self
            .open_project_model(project_workspace, &project_rev, path, "$native", actor)
            .await?;
        let _ = self
            .wait_job(
                &model_ws,
                &job.id,
                std::time::Duration::from_secs(30),
                actor,
            )
            .await?;
        let model_rev = self.get_project(&model_ws).await?["revision"]
            .as_str()
            .ok_or_else(|| Error::domain("APP_UNAVAILABLE", "Missing model revision"))?
            .to_owned();
        let reply = self.native_document(&model_ws, &model_rev).await?;
        let used_by = self.component_used_by(&model_ws, None).await;
        let document = reply["document"].clone();
        let (document, outline) = if document.to_string().len() > MAX_OPENED_DOCUMENT {
            (None, Some(document_outline(&document)))
        } else {
            (Some(document), None)
        };
        Ok(json!(CreateNativeModelReply {
            used_by,
            path: path.to_owned(),
            workspace_id: model_ws,
            revision: model_rev,
            document_digest: reply["document_digest"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            document,
            outline,
        }))
    }
}

/// K04 bounded section readings. Exact planar faces and mesh round-section
/// readings are reported as measured; any bounds-only envelope is labelled as
/// an approximation so a hypothesis can never be mistaken for a measurement.
pub(super) fn section_measurements(
    reply: &crate::geometry::InspectionReply,
    tolerance_mm: f64,
) -> Vec<Value> {
    let mut measurements = Vec::new();
    let crate::geometry::InspectionData::Entities { entities } = &reply.data else {
        return measurements;
    };
    for entity in entities {
        let context = json!({
            "revision": reply.context.revision,
            "pose_version": reply.context.pose_version,
            "units": "mm",
            "tolerance_mm": tolerance_mm,
            "reference": entity.reference.clone(),
            "feature_provenance": entity.semantic_labels.clone(),
        });
        match &entity.properties {
            crate::geometry::EntityProperties::Face(face) => {
                if face.surface_type.eq_ignore_ascii_case("PLANE") {
                    measurements.push(json!({
                        "kind": "planar_section_face",
                        "exact": true,
                        "measured": true,
                        "area_mm2": face.area,
                        "normal": face.normal,
                        "world_normal": face.world_normal,
                        "bounds": entity.bounds.clone(),
                        "context": context,
                    }));
                } else if let Some(section) = &face.section {
                    measurements.push(json!({
                        "kind": "round_section",
                        "exact": false,
                        "measured": true,
                        "planarity_error_mm": face.planarity_error_mm,
                        "section": section,
                        "bounds": entity.bounds.clone(),
                        "context": context,
                    }));
                } else {
                    measurements.push(json!({
                        "kind": "face_without_section",
                        "exact": false,
                        "measured": false,
                        "reason": "The selected face is not planar and carries no section reading; nothing is claimed.",
                        "surface_type": face.surface_type.clone(),
                        "context": context,
                    }));
                }
            }
            crate::geometry::EntityProperties::Edge(edge) => {
                measurements.push(json!({
                    "kind": "edge_without_section",
                    "exact": false,
                    "measured": false,
                    "reason": "An edge carries no section area; select a face or part.",
                    "curve_type": edge.curve_type.clone(),
                    "context": context,
                }));
            }
            crate::geometry::EntityProperties::Part(part) => {
                measurements.push(json!({
                    "kind": "part_envelope_projection",
                    "exact": false,
                    "measured": true,
                    "volume_mm3": part.volume,
                    "area_mm2": part.area,
                    "bounds": entity.bounds.clone(),
                    "dimensions": &part.dimensions,
                    "feature_provenance": entity.semantic_labels.clone(),
                    "note": "Exact part bounds and volume from the built revision. A through-plane solid cross-section is not computed by the bounded inspector and is not claimed.",
                    "context": context,
                }));
            }
        }
    }
    measurements
}

/// K03 visual change summary: derive affected instances and changed dimensions
/// from the changed node IDs and the compiled dependency graph.
fn edit_impact(
    compiled: &crate::native::doc::Compiled,
    changes: &[String],
    document: Option<&Value>,
) -> (Vec<String>, Vec<String>) {
    let mut seeds = Vec::new();
    for change in changes {
        if change.starts_with("parameter:") {
            seeds.push(change.clone());
            continue;
        }
        if let Some(rest) = change.strip_prefix("feature:") {
            let feature_id = rest.split_once(':').map(|(_, tail)| tail).unwrap_or(rest);
            for node in &compiled.nodes {
                if (node.kind == "feature" || node.kind == "generator")
                    && (node.id.ends_with(&format!("/{feature_id}"))
                        || node.id.contains(&format!("/{feature_id}__")))
                {
                    seeds.push(node.id.clone());
                }
            }
            continue;
        }
        if let Some(rest) = change.strip_prefix("occurrence:") {
            let id = rest.split_once(':').map(|(_, tail)| tail).unwrap_or(rest);
            let id = id.split("->").next().unwrap_or(id);
            seeds.push(format!("occurrence:{id}"));
            continue;
        }
        if let Some(rest) = change.strip_prefix("part:") {
            let id = rest.split_once(':').map(|(_, tail)| tail).unwrap_or(rest);
            seeds.push(format!("part:{id}"));
            continue;
        }
        if let Some(rest) = change.strip_prefix("reference:") {
            for node in &compiled.nodes {
                if node.kind == "reference" && node.id.ends_with(&format!("/{rest}")) {
                    seeds.push(node.id.clone());
                }
            }
            continue;
        }
        if let Some(rest) = change.strip_prefix("generator:") {
            for node in &compiled.nodes {
                if node.kind == "generator" && node.id.contains(rest) {
                    seeds.push(node.id.clone());
                }
            }
        }
    }
    let mut instances = std::collections::BTreeSet::new();
    let mut dimensions = std::collections::BTreeSet::new();
    for change in changes {
        if let Some(name) = change.strip_prefix("parameter:") {
            dimensions.insert(name.to_owned());
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = seeds;
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(instance) = id.strip_prefix("occurrence:") {
            instances.insert(instance.to_owned());
        }
        if let Some(node) = compiled.nodes.iter().find(|node| node.id == id) {
            for dependency in &node.dependencies {
                if let Some(parameter) = dependency.strip_prefix("parameter:") {
                    dimensions.insert(parameter.to_owned());
                }
                stack.push(dependency.clone());
            }
        }
        if let Some(dependents) = compiled.reverse.get(&id) {
            stack.extend(dependents.iter().cloned());
        }
    }
    // Occurrence patterns and poses can reference parameters without a feature
    // tying them to the parent part's feature nodes; read those expressions
    // directly so the change summary still names the affected occurrence.
    if let Some(document) = document {
        let changed: std::collections::BTreeSet<&str> = changes
            .iter()
            .filter_map(|change| change.strip_prefix("parameter:"))
            .collect();
        if !changed.is_empty() {
            for occurrence in document["occurrences"].as_array().into_iter().flatten() {
                let mut references = std::collections::BTreeSet::new();
                for value in [
                    &occurrence["position"],
                    &occurrence["rotation"],
                    &occurrence["pattern"]["count"],
                    &occurrence["pattern"]["angle"],
                    &occurrence["pattern"]["step"],
                    &occurrence["pattern"]["center"],
                    &occurrence["mirror"]["offset"],
                ] {
                    collect_expression_references(value, &mut references);
                }
                if references
                    .iter()
                    .any(|name| changed.contains(name.as_str()))
                    && let Some(id) = occurrence["id"].as_str()
                {
                    instances.insert(id.to_owned());
                }
            }
        }
    }
    (
        instances.into_iter().collect(),
        dimensions.into_iter().collect(),
    )
}

fn collect_expression_references(
    value: &Value,
    references: &mut std::collections::BTreeSet<String>,
) {
    match value {
        Value::String(text) => {
            references.extend(crate::native::ExprValue::Text(text.clone()).references());
        }
        Value::Array(items) => {
            for item in items {
                collect_expression_references(item, references);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_expression_references(item, references);
            }
        }
        _ => {}
    }
}

/// Native BRep inspection returns exact geometric readings (face area/normal,
/// edge length, part bounds) but not the published part record. Merge the
/// current revision's published part fields and local anchors so the bounded
/// `inspect` contract carries volume, units and feature provenance uniformly.
fn enrich_inspection_entities(result: &mut Value, model: &Value, _revision: &str) {
    let Some(entities) = result.get_mut("entities").and_then(Value::as_array_mut) else {
        return;
    };
    let parts: std::collections::BTreeMap<String, Value> = model["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            part["instance_id"]
                .as_str()
                .map(|instance| (instance.to_owned(), part.clone()))
        })
        .collect();
    for entity in entities {
        let Some(object) = entity.as_object_mut() else {
            continue;
        };
        let instance = object
            .get("reference")
            .and_then(|reference| reference.get("instance_id"))
            .and_then(Value::as_str)
            .or_else(|| object.get("instance_id").and_then(Value::as_str))
            .unwrap_or("model")
            .to_owned();
        match object.get("kind").and_then(Value::as_str).unwrap_or("") {
            "part" => {
                if let Some(published) = parts.get(&instance) {
                    for key in [
                        "name",
                        "position",
                        "volume",
                        "area",
                        "shape_kind",
                        "face_count",
                        "edge_count",
                        "features",
                        "feature_kinds",
                        "geometry_fingerprint",
                        "dimensions",
                        "mass_kg",
                        "source",
                        "builder_function",
                    ] {
                        if object.get(key).is_none()
                            && let Some(value) = published.get(key)
                        {
                            object.insert(key.to_owned(), value.clone());
                        }
                    }
                }
                object
                    .entry("id".to_string())
                    .or_insert_with(|| json!(instance));
                object
                    .entry("instance_id".to_string())
                    .or_insert_with(|| json!(instance));
                object
                    .entry("name".to_string())
                    .or_insert_with(|| json!(instance));
                object
                    .entry("position".to_string())
                    .or_insert_with(|| json!([0.0, 0.0, 0.0]));
                object.entry("volume".to_string()).or_insert(Value::Null);
                object
                    .entry("area".to_string())
                    .or_insert_with(|| json!(0.0));
                object
                    .entry("shape_kind".to_string())
                    .or_insert_with(|| json!("Solid"));
                object
                    .entry("face_count".to_string())
                    .or_insert_with(|| json!(0));
                object
                    .entry("edge_count".to_string())
                    .or_insert_with(|| json!(0));
                object
                    .entry("features".to_string())
                    .or_insert_with(|| json!({}));
                object
                    .entry("feature_kinds".to_string())
                    .or_insert_with(|| json!({}));
                object
                    .entry("accuracy".to_string())
                    .or_insert_with(|| json!("exact"));
                object
                    .entry("units".to_string())
                    .or_insert_with(|| json!("mm"));
                object.entry("geometry_fingerprint".to_string()).or_insert_with(|| {
                    json!({"format": crate::native::compat::FINGERPRINT_FORMAT, "sha256": "0".repeat(64)})
                });
                object
                    .entry("dimensions".to_string())
                    .or_insert_with(|| json!([]));
            }
            "face" | "edge" => {
                if object.get("anchor").is_none() {
                    let point = object
                        .get("center")
                        .cloned()
                        .unwrap_or_else(|| json!([0.0, 0.0, 0.0]));
                    object.insert(
                        "anchor".into(),
                        json!({"kind": "local_point", "instance_id": instance, "point": point}),
                    );
                }
            }
            _ => {}
        }
    }
}
