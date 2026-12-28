//! Compact only the disposable outgoing request view. The full transcript
//! stays in the chat store; this module never edits local conversation state.
//!
//! Budgets are checked independently in bytes and estimated model tokens. A
//! per-turn [`Compactor`] keeps encoded-image variants and token calibration so
//! later rounds do not decode, re-encode, or re-serialize unchanged captures.
use super::{Block, Error, Provider, ProviderRequest, Result, Role, TokenUsage, Value, json};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageEncoder, ImageReader,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops::FilterType,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;

/// Hard bounds for any decoded image accepted into compaction.
const MAX_IMAGE_EDGE: u32 = 4096;
const MAX_IMAGE_PIXELS: u64 = 16_000_000;
const MAX_IMAGE_ALLOC: u64 = 96 << 20;
const MAX_ENCODE_TIME: Duration = Duration::from_secs(5);
const MAX_IMAGE_CACHE_BYTES: usize = 48 << 20;
/// A single image below this size is not worth decoding.
const SHRINK_THRESHOLD_BYTES: usize = 8 * 1024;
/// Reserved for the synthetic tiny image test fixtures.
const MIN_SHRINK_BYTES: usize = 1024;

#[derive(Clone, Debug, Default)]
pub(super) struct TokenCalibration {
    /// Provider token estimate for one image block.
    pub image_tokens: u64,
    /// Approximate serialized text characters per provider token.
    pub chars_per_token: f64,
}
impl TokenCalibration {
    fn image_tokens(&self) -> u64 {
        if self.image_tokens == 0 {
            1200
        } else {
            self.image_tokens
        }
    }
    fn chars_per_token(&self) -> f64 {
        if self.chars_per_token <= 0.0 {
            4.0
        } else {
            self.chars_per_token
        }
    }
}

#[derive(Debug)]
pub(super) struct FitOutcome {
    pub bytes: usize,
    pub encoded: Option<Vec<u8>>,
    pub token_estimate: u64,
}

#[derive(Clone, Debug, Default)]
struct CachedImage {
    mime: String,
    data: String,
}

#[derive(Default)]
struct ImageCache {
    /// Raw decoded image bytes keyed by SHA-256 of the current or original data.
    original_bytes: HashMap<String, Arc<Vec<u8>>>,
    /// Maps a digest of an encoded payload back to the original digest.
    alias: HashMap<String, String>,
    /// Encoded variants keyed by original digest and target edge.
    variants: HashMap<(String, u32), CachedImage>,
    bytes: usize,
}
impl ImageCache {
    fn insert_original(&mut self, digest: String, bytes: Vec<u8>) -> Arc<Vec<u8>> {
        if let Some(existing) = self.original_bytes.get(&digest) {
            return existing.clone();
        }
        if self.bytes.saturating_add(bytes.len()) > MAX_IMAGE_CACHE_BYTES {
            // Bound memory: drop the cache rather than grow without limit.
            self.original_bytes.clear();
            self.alias.clear();
            self.variants.clear();
            self.bytes = 0;
        }
        let arc = Arc::new(bytes);
        self.bytes = self.bytes.saturating_add(arc.len());
        self.original_bytes.insert(digest, arc.clone());
        arc
    }
}

#[derive(Default)]
pub(super) struct Compactor {
    images: ImageCache,
    calibration: TokenCalibration,
}

impl Compactor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn estimate(&self, request: &ProviderRequest) -> u64 {
        estimate_tokens(request, &self.calibration)
    }

    /// Update image/reasoning token estimates from provider-reported usage.
    pub fn calibrate(&mut self, request: &ProviderRequest, usage: Option<&TokenUsage>) {
        let Some(usage) = usage else {
            return;
        };
        let reported = if usage.context_tokens > 0 {
            usage.context_tokens
        } else {
            usage.input_tokens
        };
        if reported == 0 {
            return;
        }
        let image_count = image_count(request) as u64;
        let reasoning_bytes: usize = request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                Block::Native { value }
                    if value["type"] == "openrouter_reasoning_details"
                        || value["type"] == "thinking"
                        || value["type"] == "redacted_thinking" =>
                {
                    Some(serialized_len(value))
                }
                _ => None,
            })
            .sum();
        let text_bytes = text_bytes(request).saturating_add(reasoning_bytes) as u64;
        let text_tokens =
            ((text_bytes as f64) / self.calibration.chars_per_token().max(1.0)).ceil() as u64;
        if image_count > 0 {
            let estimated_images = image_count * self.calibration.image_tokens();
            let total = text_tokens.saturating_add(estimated_images);
            if reported > text_tokens.saturating_add(image_count) {
                let observed =
                    (reported.saturating_sub(text_tokens) / image_count).clamp(160, 4096);
                // Smooth calibration to avoid reacting to one noisy upstream report.
                self.calibration.image_tokens = if self.calibration.image_tokens == 0 {
                    observed
                } else {
                    (self.calibration.image_tokens * 3 + observed) / 4
                };
            }
            let _ = total;
        } else if text_bytes > 0 && reported > 0 {
            let observed = (text_bytes as f64 / reported as f64).clamp(1.5, 8.0);
            self.calibration.chars_per_token =
                (self.calibration.chars_per_token() * 3.0 + observed) / 4.0;
        }
    }
}

// Repeated reads can dominate a turn well before any one request hits its
// context limit. Keep the newest full copy and every call/result pairing.
fn compact_duplicate_reads(request: &mut ProviderRequest, names: &HashMap<String, String>) {
    let mut seen = HashMap::new();
    for message in request.messages.iter_mut().rev() {
        for block in message.content.iter_mut().rev() {
            let Block::ToolResult {
                tool_use_id,
                result,
                is_error: false,
            } = block
            else {
                continue;
            };
            let Some(name) = names.get(tool_use_id) else {
                continue;
            };
            if !matches!(
                name.as_str(),
                "native_graph" | "get_native_document" | "get_project"
            ) {
                continue;
            }
            let Ok(bytes) = serde_json::to_vec(result) else {
                continue;
            };
            if bytes.len() < 2048 {
                continue;
            }
            let key = (name, Sha256::digest(&bytes));
            let latest = seen.entry(key).or_insert_with(|| tool_use_id.clone());
            if latest != tool_use_id {
                let mut summary = summarize_result(name, result);
                summary["identical_to_tool_call"] = json!(latest);
                *result = summary;
            }
        }
    }
}

// Shrink repeated CAD reads once the prompt passes `trigger`, down to `target`.
// Every rewrite loses the provider's prompt cache from there on, and a dropped
// read is often read again, so this runs rarely and frees a lot at once. Reads
// of replaced revisions go first. The latest batch stays intact for the model
// to act on, and images, failures and edit receipts are left alone.
pub(super) fn compact_old_reads(
    request: &mut ProviderRequest,
    compactor: &Compactor,
    trigger: u64,
    target: u64,
) {
    let mut estimate = estimate_tokens(request, &compactor.calibration);
    if estimate <= trigger {
        return;
    }
    let names = tool_names(request);
    let revisions = latest_revisions(request);
    let len = request.messages.len().saturating_sub(1);
    let passes = [true, false];
    for (replaced_only, message_index) in passes
        .into_iter()
        .flat_map(|pass| (0..len).map(move |index| (pass, index)))
    {
        let message = &mut request.messages[message_index];
        for block in &mut message.content {
            let Block::ToolResult {
                tool_use_id,
                result,
                is_error: false,
            } = block
            else {
                continue;
            };
            let Some(name) = names.get(tool_use_id) else {
                continue;
            };
            if !matches!(
                name.as_str(),
                "get_native_document" | "native_graph" | "get_project"
            ) || has_images(result)
                || result.get("error").is_some()
                || result.get("omitted").is_some()
            {
                continue;
            }
            let current = result["workspace_id"]
                .as_str()
                .and_then(|workspace| revisions.get(workspace))
                .is_none_or(|latest| result["revision"].as_str() == Some(latest));
            if replaced_only && current {
                continue;
            }
            let size = result_text_len(result);
            if size < 8192 {
                continue;
            }
            let summary = summarize_result(name, result);
            let saved = size.saturating_sub(result_text_len(&summary));
            if saved > 0 {
                *result = summary;
                estimate = estimate.saturating_sub(
                    (saved as f64 / compactor.calibration.chars_per_token()) as u64,
                );
                if estimate <= target {
                    return;
                }
            }
        }
    }
}

/// Whether replacing the rounds between the prompt and the latest exchange
/// with a note would shrink the request to `target`.
pub(super) fn can_condense(
    request: &mut ProviderRequest,
    prompt: usize,
    compactor: &Compactor,
    target: u64,
) -> bool {
    let Some(range) = condensable(request, prompt) else {
        return false;
    };
    let start = range.start;
    let earlier: Vec<_> = request.messages.drain(range).collect();
    let left = compactor.estimate(request);
    request.messages.splice(start..start, earlier);
    left <= target
}

/// Everything after the prompt except the latest calls and their results.
fn condensable(request: &ProviderRequest, prompt: usize) -> Option<std::ops::Range<usize>> {
    let end = request.messages.len().checked_sub(2)?;
    (end > prompt + 1 && request.messages[end].role == Role::Assistant).then_some(prompt + 1..end)
}

/// Drop the rounds a note now covers and return an exact record of them: what
/// changed, what failed, and the IDs later calls need. The note is a model's
/// recollection, so values that must be right are copied here instead.
pub(super) fn condense(request: &mut ProviderRequest, prompt: usize) -> Vec<String> {
    let Some(range) = condensable(request, prompt) else {
        return vec![];
    };
    let inputs = tool_inputs(request);
    let mut record = vec![];
    for block in request
        .messages
        .drain(range)
        .flat_map(|message| message.content)
    {
        let Block::ToolResult {
            tool_use_id,
            result,
            is_error,
        } = block
        else {
            continue;
        };
        let Some((name, input)) = inputs.get(&tool_use_id) else {
            continue;
        };
        let job = [&result["observed_job"], &result["job"]]
            .into_iter()
            .find(|job| job.is_object())
            .unwrap_or(&Value::Null);
        let changes = matches!(
            name.as_str(),
            "edit_native"
                | "build"
                | "undo"
                | "redo"
                | "set_parameter"
                | "set_annotation"
                | "delete_annotation"
                | "define_mechanism"
                | "place_model"
                | "replace_model"
        ) || name.contains("_mesh_")
            || name.ends_with("_mesh");
        if is_error || job["state"] == "failed" {
            let message = result["message"]
                .as_str()
                .or_else(|| job["error"]["message"].as_str())
                .unwrap_or("no reason given");
            record.push(format!(
                "{name} {} FAILED: {}",
                truncate_text(&input.to_string(), 400),
                truncate_text(message, 300)
            ));
        } else if changes {
            let mut ids = pick(&result, &["workspace_id", "revision", "draft_id"]);
            for key in ["state", "resulting_revision"] {
                if !job[key].is_null() {
                    ids[key] = job[key].clone();
                }
            }
            record.push(format!(
                "{name} {} -> {ids}",
                truncate_text(&input.to_string(), 1500)
            ));
        } else if matches!(
            name.as_str(),
            "open_native_model" | "create_native_model" | "open_model_version" | "capture_views"
        ) {
            let ids = pick(
                &result,
                &["workspace_id", "path", "revision", "document_digest", "capture_id"],
            );
            record.push(format!("{name} -> {ids}"));
        }
    }
    record
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter(|key| !value[**key].is_null())
            .map(|key| ((*key).to_owned(), value[*key].clone()))
            .collect(),
    )
}

/// The newest revision each workspace's tool results mention.
fn latest_revisions(request: &ProviderRequest) -> HashMap<String, String> {
    let inputs = tool_inputs(request);
    let mut latest = HashMap::new();
    for block in request.messages.iter().flat_map(|message| &message.content) {
        let Block::ToolResult {
            tool_use_id,
            result,
            is_error: false,
        } = block
        else {
            continue;
        };
        let workspace = result["workspace_id"].as_str().or_else(|| {
            inputs
                .get(tool_use_id)
                .and_then(|(_, input)| input["workspace_id"].as_str())
        });
        let revision = result["observed_job"]["resulting_revision"]
            .as_str()
            .or_else(|| result["revision"].as_str());
        if let (Some(workspace), Some(revision)) = (workspace, revision) {
            latest.insert(workspace.to_owned(), revision.to_owned());
        }
    }
    latest
}

pub(super) async fn fit(
    request: &mut ProviderRequest,
    prompt: &mut usize,
    provider: &dyn Provider,
    configured: usize,
    token_limit: Option<u64>,
    compactor: &mut Compactor,
    cancel: &mut watch::Receiver<bool>,
) -> Result<FitOutcome> {
    let mut byte_limit = provider.context_limit(configured);
    let tools = tool_names(request);
    compact_duplicate_reads(request, &tools);
    let inputs = tool_inputs(request);
    let mut outcome = measure(request, provider, compactor, token_limit)?;
    if outcome.bytes > byte_limit && configured > byte_limit {
        byte_limit = provider
            .expanded_limit(configured, outcome.bytes, cancel)
            .await?;
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    check_cancel(cancel)?;

    // 1. Retire stale captures first: older views of the same workspace,
    // revision, pose and camera are less valuable than unrelated references.
    let newest_capture = request.messages.iter().rposition(|message| {
        message.content.iter().any(|block| match block {
            Block::ToolResult { result, .. } => has_images(result),
            _ => false,
        })
    });
    if let Some(newest) = newest_capture {
        let mut keep_signatures: HashSet<CaptureSignature> = HashSet::new();
        for block in &request.messages[newest].content {
            if let Block::ToolResult { result, .. } = block
                && let Some(sig) = capture_signature(result, &inputs)
            {
                keep_signatures.insert(sig);
            }
        }
        for (index, message) in request.messages.iter_mut().enumerate() {
            if index == newest {
                continue;
            }
            for block in &mut message.content {
                if let Block::ToolResult { result, .. } = block {
                    let stale = capture_signature(result, &inputs).is_some_and(|sig| {
                        keep_signatures.contains(&sig) && !is_compared_pair(result)
                    });
                    if stale && has_images(result) {
                        omit_result_images(result);
                    }
                }
            }
        }
        outcome = measure(request, provider, compactor, token_limit)?;
        if fits(&outcome, byte_limit, token_limit) {
            return Ok(outcome);
        }
    }

    // 2. Earlier history attachments are not needed to reproduce the current
    // workspace; keep them as text placeholders.
    let history_end = (*prompt).min(request.messages.len());
    for message in &mut request.messages[1..history_end] {
        for block in &mut message.content {
            if matches!(block, Block::Native{value} if value["type"]=="image") {
                *block = Block::Text {
                    text: "[Earlier attachment omitted]".into(),
                };
            }
        }
    }
    outcome = measure(request, provider, compactor, token_limit)?;
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 3. Preserve the latest result batch (and before/after pairs) while
    // omitting older images. Labels and capture metadata remain in text form.
    if let Some(last) = newest_capture {
        for message in &mut request.messages[..last] {
            for block in &mut message.content {
                if let Block::ToolResult { result, .. } = block
                    && has_images(result)
                {
                    omit_result_images(result);
                }
            }
        }
    }
    outcome = measure(request, provider, compactor, token_limit)?;
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 4. Summarize large older successful results with tool-specific fields.
    let len = request.messages.len();
    let start = (*prompt + 1).min(len);
    let end = len.saturating_sub(1);
    for index in start..end {
        if fits(&outcome, byte_limit, token_limit) {
            return Ok(outcome);
        }
        let mut changed = false;
        for block in &mut request.messages[index].content {
            if let Block::ToolResult {
                tool_use_id,
                result,
                is_error,
            } = block
                && !*is_error
                && result
                    .get("observed_job")
                    .and_then(|job| job["state"].as_str())
                    != Some("failed")
                && !has_images(result)
                && serialized_len(result) > 2 * 1024
            {
                let tool = tools.get(tool_use_id).map(String::as_str).unwrap_or("");
                let summary = summarize_result(tool, result);
                if serialized_len(&summary) < serialized_len(result) {
                    *result = summary;
                    changed = true;
                }
            }
        }
        if changed {
            outcome = measure(request, provider, compactor, token_limit)?;
        }
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 5. Group history by complete exchanges and drop the oldest groups.
    while !fits(&outcome, byte_limit, token_limit) && *prompt > 1 {
        let Some(next_prompt) = drop_oldest_history_group(request, *prompt) else {
            break;
        };
        *prompt = next_prompt;
        outcome = measure(request, provider, compactor, token_limit)?;
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 6. Shrink tool images before touching user-supplied references. Each
    // group (a capture or a before/after comparison) shrinks atomically so
    // paired labels and views stay together.
    for edge in [1024, 640, 384] {
        if fits(&outcome, byte_limit, token_limit) {
            return Ok(outcome);
        }
        if shrink_tool_images(request, *prompt, edge, compactor, cancel).await? {
            outcome = measure(request, provider, compactor, token_limit)?;
        }
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 7. Project oversized results. Read-only tools can be paginated or
    // re-queried safely; mutation results are never replayed and retain only
    // their identity, verification and terminal state.
    project_oversized_results(
        request,
        &tools,
        &mut outcome,
        byte_limit,
        token_limit,
        provider,
        compactor,
    )?;
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 8. Finally shrink user references, then drop older user history groups.
    for edge in [1024, 640, 384] {
        if fits(&outcome, byte_limit, token_limit) {
            return Ok(outcome);
        }
        if shrink_user_images(request, *prompt, edge, compactor, cancel).await? {
            outcome = measure(request, provider, compactor, token_limit)?;
        }
    }
    while !fits(&outcome, byte_limit, token_limit) && *prompt > 1 {
        let Some(next_prompt) = drop_oldest_history_group(request, *prompt) else {
            break;
        };
        *prompt = next_prompt;
        outcome = measure(request, provider, compactor, token_limit)?;
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    // 9. Drop oldest completed tool-round groups if the latest exchange still
    // cannot fit. Keep the current prompt and the newest round intact.
    while !fits(&outcome, byte_limit, token_limit) {
        if !drop_oldest_round_group(request, *prompt) {
            break;
        }
        outcome = measure(request, provider, compactor, token_limit)?;
    }
    if fits(&outcome, byte_limit, token_limit) {
        return Ok(outcome);
    }

    let largest = largest_component(request, provider)?;
    let remedy = remedy_for(&largest.0);
    Err(Error::domain(
        "AGENT_LIMIT",
        format!(
            "The current workspace and assistant request are too large even after compacting context ({}; {} bytes, ~{} tokens). Try this: {remedy}.",
            largest.0, outcome.bytes, outcome.token_estimate
        ),
    ))
}

fn fits(outcome: &FitOutcome, bytes: usize, tokens: Option<u64>) -> bool {
    outcome.bytes <= bytes && tokens.is_none_or(|limit| outcome.token_estimate <= limit)
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() {
        Err(Error::domain("CANCELLED", "Agent stopped"))
    } else {
        Ok(())
    }
}

fn measure(
    request: &ProviderRequest,
    provider: &dyn Provider,
    compactor: &mut Compactor,
    token_limit: Option<u64>,
) -> Result<FitOutcome> {
    let _ = token_limit;
    let token_estimate = estimate_tokens(request, &compactor.calibration);
    let (bytes, encoded) = match provider.serialize_request(request)? {
        Some(bytes) => {
            let len = bytes.len();
            (len, Some(bytes))
        }
        None => (provider.request_bytes(request)?, None),
    };
    Ok(FitOutcome {
        bytes,
        encoded,
        token_estimate,
    })
}

fn estimate_tokens(request: &ProviderRequest, calibration: &TokenCalibration) -> u64 {
    let text = text_bytes(request) as f64;
    let text_tokens = (text / calibration.chars_per_token()).ceil() as u64;
    let images = image_count(request) as u64 * calibration.image_tokens();
    let tool_args = request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            Block::ToolUse { input, .. } => Some(serialized_len(input)),
            _ => None,
        })
        .sum::<usize>() as u64;
    let reasoning = request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            Block::Native { value }
                if value["type"] == "openrouter_reasoning_details"
                    || value["type"] == "thinking"
                    || value["type"] == "redacted_thinking" =>
            {
                Some(serialized_len(value))
            }
            _ => None,
        })
        .sum::<usize>() as u64;
    text_tokens
        .saturating_add(images)
        .saturating_add(tool_args / 4)
        .saturating_add(reasoning / 4)
}

fn text_bytes(request: &ProviderRequest) -> usize {
    let mut total = request.system.len();
    for message in &request.messages {
        for block in &message.content {
            match block {
                Block::Text { text } => total += text.len(),
                Block::ToolResult { result, .. } => total += result_text_len(result),
                _ => {}
            }
        }
    }
    total += serde_json::to_vec(&request.tools)
        .map(|b| b.len())
        .unwrap_or(0);
    total
}

fn result_text_len(result: &Value) -> usize {
    fn walk(value: &Value) -> usize {
        match value {
            Value::String(s) => s.len(),
            Value::Array(items) => items.iter().map(walk).sum(),
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| {
                    if key == "data"
                        && value
                            .as_str()
                            .is_some_and(|data| data.len() > 4096 || data.starts_with('i'))
                    {
                        0
                    } else {
                        key.len() + walk(value)
                    }
                })
                .sum(),
            _ => value.to_string().len(),
        }
    }
    walk(result)
}

fn image_count(request: &ProviderRequest) -> usize {
    let mut count = 0;
    for message in &request.messages {
        for block in &message.content {
            match block {
                Block::Native { value } if value["type"] == "image" => count += 1,
                Block::ToolResult { result, .. } => {
                    if result.get("image").is_some() {
                        count += 1;
                    }
                    if let Some(images) = result.get("images").and_then(Value::as_array) {
                        count += images.len();
                    }
                }
                _ => {}
            }
        }
    }
    count
}

fn has_images(result: &Value) -> bool {
    result.get("image").is_some()
        || result
            .get("images")
            .and_then(Value::as_array)
            .is_some_and(|images| !images.is_empty())
}

fn omit_result_images(result: &mut Value) {
    let Some(object) = result.as_object_mut() else {
        return;
    };
    let mut labels = Vec::new();
    if let Some(image) = object.remove("image")
        && let Some(label) = image["label"].as_str()
    {
        labels.push(json!(label));
    }
    if let Some(images) = object.remove("images")
        && let Some(images) = images.as_array()
    {
        for image in images {
            if let Some(label) = image["label"].as_str() {
                labels.push(json!(label));
            }
        }
    }
    if !object.contains_key("image") && !object.contains_key("images") && !labels.is_empty() {
        object.insert("omitted_image_labels".into(), json!(labels));
    }
    object.insert("images_omitted".into(), json!(true));
}

fn is_compared_pair(result: &Value) -> bool {
    result.get("compared_to").is_some()
        || result
            .get("images")
            .and_then(Value::as_array)
            .is_some_and(|images| {
                images.iter().any(|image| {
                    image["label"]
                        .as_str()
                        .is_some_and(|label| label.contains("before") || label.contains("after"))
                })
            })
}

type CaptureSignature = (String, String, String, String);

fn capture_signature(
    result: &Value,
    inputs: &HashMap<String, (String, Value)>,
) -> Option<CaptureSignature> {
    let mut workspace = result["workspace_id"].as_str().map(str::to_string);
    let mut revision = result["revision"].as_str().map(str::to_string);
    let mut pose = result["pose_version"].as_str().map(str::to_string);
    let mut camera = result["camera"]
        .as_object()
        .map(|camera| serde_json::to_string(camera).unwrap_or_default());
    if let Some(views) = result["views"].as_array() {
        for view in views {
            for side in [&view["after"], &view["before"]] {
                workspace = workspace
                    .or_else(|| side["context"]["workspace_id"].as_str().map(str::to_string));
                revision =
                    revision.or_else(|| side["context"]["revision"].as_str().map(str::to_string));
                if pose.is_none() {
                    pose = side["context"]["pose_version"].as_str().map(str::to_string);
                }
                if pose.is_none() {
                    pose = side["context"]["pose_version"]
                        .as_u64()
                        .map(|v| v.to_string());
                }
                if camera.is_none() {
                    camera = side["camera"]
                        .as_object()
                        .map(|camera| serde_json::to_string(camera).unwrap_or_default());
                }
                workspace = workspace.or_else(|| side["workspace_id"].as_str().map(str::to_string));
                revision = revision.or_else(|| side["revision"].as_str().map(str::to_string));
            }
        }
    }
    if workspace.is_none() || revision.is_none() || pose.is_none() || camera.is_none() {
        for (_, value) in inputs.values() {
            if workspace.is_none() {
                workspace = value["workspace_id"].as_str().map(str::to_string);
            }
            if revision.is_none() {
                revision = value["revision"].as_str().map(str::to_string);
            }
            if pose.is_none() {
                pose = value["pose_version"]
                    .as_u64()
                    .map(|v| v.to_string())
                    .or_else(|| value["pose_version"].as_str().map(str::to_string));
            }
            if camera.is_none() {
                camera = value["camera"]
                    .as_object()
                    .map(|camera| serde_json::to_string(camera).unwrap_or_default())
                    .or_else(|| value["camera_preset"].as_str().map(str::to_string));
            }
        }
    }
    Some((workspace?, revision?, pose?, camera.unwrap_or_default()))
}

fn tool_names(request: &ProviderRequest) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for message in &request.messages {
        for block in &message.content {
            if let Block::ToolUse { id, name, .. } = block {
                names.insert(id.clone(), name.clone());
            }
        }
    }
    names
}

fn tool_inputs(request: &ProviderRequest) -> HashMap<String, (String, Value)> {
    let mut inputs = HashMap::new();
    for message in &request.messages {
        for block in &message.content {
            if let Block::ToolUse { id, name, input } = block {
                inputs.insert(id.clone(), (name.clone(), input.clone()));
            }
        }
    }
    inputs
}

fn summarize_result(tool: &str, result: &Value) -> Value {
    let mut summary = serde_json::Map::new();
    let fields: &[&str] = match tool {
        "capture_views" | "compare_views" => &[
            "workspace_id",
            "capture_id",
            "compared_to",
            "revision",
            "pose_version",
            "views",
            "status",
        ],
        "inspect" => &[
            "revision",
            "pose_version",
            "units",
            "query",
            "summary",
            "part_count",
            "truncated",
        ],
        "build" | "set_parameter" | "set_annotation" | "define_mechanism" | "delete_annotation"
        | "undo" | "edit_native" => &[
            "revision",
            "draft_id",
            "document_digest",
            "observed_job",
            "verification_summary",
            "verification_error",
            "status",
        ],
        "get_job" => &[
            "id",
            "state",
            "working_revision",
            "resulting_revision",
            "verification_summary",
            "error",
            "diagnostics",
        ],
        "export" | "export_stl" => &[
            "revision",
            "format",
            "handle",
            "path",
            "status",
            "exchange_metadata",
            "files",
        ],
        "get_project" | "get_native_document" | "native_graph" => &[
            "workspace_id",
            "revision",
            "pose_version",
            "document_digest",
            "status",
            "part_count",
            "counts",
        ],
        "search_source" | "read_source" => &[
            "path",
            "cursor",
            "next_cursor",
            "next_line",
            "count",
            "status",
        ],
        _ => &[
            "revision",
            "capture_id",
            "compared_to",
            "pose_version",
            "workspace_id",
            "units",
            "entities",
            "selection",
            "pending_edit",
            "selection_ids",
            "verification_summary",
            "verification_error",
            "status",
            "id",
            "error",
            "diagnostics",
        ],
    };
    for key in fields {
        if let Some(value) = result.get(*key) {
            if key == &"views" {
                if let Some(views) = value.as_array() {
                    let compact = views
                        .iter()
                        .take(8)
                        .map(|view| {
                            json!({
                                "view": view["view"],
                                "before": view["before"].as_object().map(|_| json!({"camera": view["before"]["camera"], "revision": view["before"]["context"]["revision"], "pose_version": view["before"]["context"]["pose_version"]})),
                                "after": view["after"].as_object().map(|_| json!({"camera": view["after"]["camera"], "revision": view["after"]["context"]["revision"], "pose_version": view["after"]["context"]["pose_version"]})),
                            })
                        })
                        .collect::<Vec<_>>();
                    summary.insert("views".into(), json!(compact));
                }
                continue;
            }
            if key == &"observed_job" {
                summary.insert(
                    "observed_job".into(),
                    json!({
                        "id": value["id"],
                        "state": value["state"],
                        "resulting_revision": value["resulting_revision"],
                        "working_revision": value["working_revision"],
                    }),
                );
                continue;
            }
            let size = serialized_len(value);
            if size <= 2048 {
                summary.insert((*key).into(), value.clone());
            } else if let Some(text) = value.as_str() {
                summary.insert((*key).into(), json!(truncate_text(text, 1024)));
            } else {
                summary.insert((*key).into(), json!({"omitted": format!("{} bytes", size)}));
            }
        }
    }
    if let Some(images) = result.get("images").and_then(Value::as_array) {
        let labels = images
            .iter()
            .filter_map(|image| image["label"].as_str())
            .map(|label| json!(label))
            .collect::<Vec<_>>();
        if !labels.is_empty() {
            summary.insert("omitted_image_labels".into(), json!(labels));
            summary.insert("images_omitted".into(), json!(true));
        }
    }
    summary.insert(
        "omitted".into(),
        json!(format!(
            "Earlier {tool} output compacted. Query current state with read-only tools (pagination/cursor supported where advertised); never replay a mutation to recover omitted output."
        )),
    );
    Value::Object(summary)
}

fn drop_oldest_history_group(request: &mut ProviderRequest, prompt: usize) -> Option<usize> {
    // History starts at message 1. Messages before `prompt` are complete
    // exchanges. A group starts at each plain user message and includes its
    // following assistant message(s), keeping pairs together.
    if prompt <= 1 || request.messages.len() <= prompt {
        return None;
    }
    let start = 1;
    let mut end = None;
    for index in (start + 1)..prompt {
        let is_user_text = request.messages[index].role == Role::User
            && request.messages[index]
                .content
                .iter()
                .any(|block| matches!(block, Block::Text { .. }))
            && !request.messages[index]
                .content
                .iter()
                .any(|block| matches!(block, Block::ToolResult { .. }));
        if is_user_text {
            end = Some(index);
            break;
        }
    }
    let end = end.unwrap_or(prompt);
    request.messages.drain(start..end);
    Some(prompt - (end - start))
}

fn drop_oldest_round_group(request: &mut ProviderRequest, prompt: usize) -> bool {
    // Current-turn rounds are [assistant tool_use, user tool_result] pairs.
    // Never drop the newest pair; older complete pairs may go together.
    let len = request.messages.len();
    if len < prompt + 3 {
        return false;
    }
    let last_round_start = request.messages[..len - 1]
        .iter()
        .rposition(|message| message.role == Role::Assistant)
        .unwrap_or(prompt);
    let mut start = prompt;
    while start < last_round_start {
        if request.messages[start].role == Role::Assistant
            && start + 1 < len
            && request.messages[start + 1].role == Role::User
        {
            request.messages.drain(start..start + 2);
            return true;
        }
        start += 1;
    }
    false
}

async fn shrink_tool_images(
    request: &mut ProviderRequest,
    prompt: usize,
    edge: u32,
    compactor: &mut Compactor,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let mut changed = false;
    // Skipping the newest message handles old results first. Pairs remain
    // together because every image in one result uses the same edge.
    for index in (prompt..request.messages.len()).rev() {
        check_cancel(cancel)?;
        for block in &mut request.messages[index].content {
            if let Block::ToolResult { result, .. } = block {
                if let Some(image) = result.get_mut("image")
                    && shrink_cached(&mut compactor.images, image, "mime_type", edge, cancel)
                        .await?
                {
                    changed = true;
                }
                if let Some(images) = result.get_mut("images").and_then(Value::as_array_mut) {
                    for image in images.iter_mut() {
                        if shrink_cached(&mut compactor.images, image, "mime_type", edge, cancel)
                            .await?
                        {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    Ok(changed)
}

async fn shrink_user_images(
    request: &mut ProviderRequest,
    prompt: usize,
    edge: u32,
    compactor: &mut Compactor,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let mut changed = false;
    for message in &mut request.messages[prompt..] {
        check_cancel(cancel)?;
        for block in &mut message.content {
            if let Block::Native { value } = block
                && value["type"] == "image"
                && shrink_cached(
                    &mut compactor.images,
                    &mut value["source"],
                    "media_type",
                    edge,
                    cancel,
                )
                .await?
            {
                changed = true;
            }
        }
    }
    Ok(changed)
}

async fn shrink_cached(
    cache: &mut ImageCache,
    value: &mut Value,
    mime_field: &str,
    edge: u32,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let Some(data_str) = value["data"].as_str() else {
        return Ok(false);
    };
    let Some(mime) = value[mime_field].as_str() else {
        return Ok(false);
    };
    if !matches!(mime, "image/png" | "image/jpeg") {
        return Ok(false);
    }
    if data_str.len() < MIN_SHRINK_BYTES {
        return Ok(false);
    }
    let data_digest = hex(&Sha256::digest(data_str.as_bytes()));
    let original_digest = cache
        .alias
        .get(&data_digest)
        .cloned()
        .unwrap_or_else(|| data_digest.clone());
    if let Some(cached) = cache
        .variants
        .get(&(original_digest.clone(), edge))
        .cloned()
    {
        if cached.data.len() >= data_str.len() {
            return Ok(false);
        }
        value["data"] = json!(cached.data);
        value[mime_field] = json!(cached.mime);
        return Ok(true);
    }
    if data_str.len() < SHRINK_THRESHOLD_BYTES {
        // Small captures are cheap; still shrink when over budget so dimension
        // boundaries match larger groups.
    }
    let Ok(raw) = STANDARD.decode(data_str) else {
        return Ok(false);
    };
    let raw_digest = hex(&Sha256::digest(&raw));
    let original = if let Some(original) = cache.original_bytes.get(&raw_digest) {
        original.clone()
    } else {
        cache.insert_original(raw_digest.clone(), raw)
    };
    cache
        .alias
        .insert(original_digest.clone(), raw_digest.clone());
    cache.alias.insert(data_digest, raw_digest.clone());
    check_cancel(cancel)?;
    let input = original.clone();
    let mime_owned = mime.to_string();
    let task = tokio::task::spawn_blocking(move || encode_variant(&input, &mime_owned, edge));
    let result = tokio::time::timeout(MAX_ENCODE_TIME, task)
        .await
        .ok()
        .and_then(|joined| joined.ok())
        .flatten();
    check_cancel(cancel)?;
    let Some((encoded_mime, encoded)) = result else {
        return Ok(false);
    };
    if encoded.len() >= data_str.len() {
        return Ok(false);
    }
    let encoded_b64 = STANDARD.encode(&encoded);
    if encoded_b64.len() >= data_str.len() {
        return Ok(false);
    }
    let cached = CachedImage {
        mime: encoded_mime.clone(),
        data: encoded_b64.clone(),
    };
    let encoded_digest = hex(&Sha256::digest(&encoded));
    cache.alias.insert(encoded_digest, raw_digest.clone());
    cache.bytes = cache.bytes.saturating_add(encoded_b64.len());
    cache.variants.insert((original_digest, edge), cached);
    value["data"] = json!(encoded_b64);
    value[mime_field] = json!(encoded_mime);
    Ok(true)
}

/// Resize from the original bytes and compare JPEG/PNG line-art candidates.
fn encode_variant(raw: &[u8], mime: &str, edge: u32) -> Option<(String, Vec<u8>)> {
    let mut reader = ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let pixels = image.width() as u64 * image.height() as u64;
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    let max_edge = edge.min(image.width().max(image.height()));
    let resized = if max_edge < image.width() || max_edge < image.height() {
        image.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        image
    };
    let has_alpha = matches!(
        resized,
        DynamicImage::ImageRgba8(_) | DynamicImage::ImageLumaA8(_)
    );
    let mut jpeg = Vec::new();
    let rgb = resized.to_rgb8();
    let mut jpeg_encoder = JpegEncoder::new_with_quality(&mut jpeg, 85);
    jpeg_encoder.encode_image(&rgb).ok()?;
    let mut best = ("image/jpeg".to_string(), jpeg);
    // PNG preserves transparent backgrounds and line art. Only attempt when
    // bounded pixel work fits comfortably in the encoding budget.
    if pixels <= 4_000_000 {
        let mut png = Vec::new();
        let encoder = PngEncoder::new(&mut png);
        let encoded = if has_alpha {
            encoder.write_image(
                &resized.to_rgba8(),
                resized.width(),
                resized.height(),
                image::ExtendedColorType::Rgba8,
            )
        } else {
            encoder.write_image(
                &rgb,
                resized.width(),
                resized.height(),
                image::ExtendedColorType::Rgb8,
            )
        };
        if encoded.is_ok() && png.len() < best.1.len() {
            best = ("image/png".to_string(), png);
        }
    }
    // Keep the original format only if resizing to a smaller edge and PNG
    // didn't improve; JPEG is usually competitive for screenshots.
    let _ = mime;
    Some(best)
}

fn project_oversized_results(
    request: &mut ProviderRequest,
    tools: &HashMap<String, String>,
    outcome: &mut FitOutcome,
    byte_limit: usize,
    token_limit: Option<u64>,
    provider: &dyn Provider,
    compactor: &mut Compactor,
) -> Result<()> {
    let len = request.messages.len();
    for index in (0..len).rev() {
        if fits(outcome, byte_limit, token_limit) {
            break;
        }
        let mut changed = false;
        for block in &mut request.messages[index].content {
            if let Block::ToolResult {
                tool_use_id,
                result,
                is_error,
            } = block
            {
                let tool = tools.get(tool_use_id).map(String::as_str).unwrap_or("");
                let limit = if *is_error { 1024 } else { 2048 };
                if serialized_len(result) > limit {
                    let projected = project_result(tool, result, *is_error, limit);
                    if serialized_len(&projected) < serialized_len(result) {
                        *result = projected;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            *outcome = measure(request, provider, compactor, token_limit)?;
        }
    }
    Ok(())
}

fn is_read_only_tool(tool: &str) -> bool {
    matches!(
        tool,
        "get_project"
            | "get_selection"
            | "inspect"
            | "list_feature_faces"
            | "list_model_versions"
            | "open_model_version"
            | "native_graph"
            | "get_native_document"
            | "native_schema"
            | "get_job"
            | "get_motion"
            | "search_source"
            | "read_source"
            | "trace_cad_edge"
            | "trace_mesh_edges"
            | "list_requirements"
            | "get_requirement"
            | "check_interference"
            | "check_printability"
            | "capture_views"
            | "point_out"
            | "show_motion"
            | "find_connections"
            | "compare_views"
    )
}

fn project_result(tool: &str, result: &Value, is_error: bool, limit: usize) -> Value {
    let mut object = match result.as_object() {
        Some(object) => object.clone(),
        None => {
            return json!({"omitted": "Earlier result compacted", "value": truncate_text(&result.to_string(), limit.min(2048))});
        }
    };
    // Always keep identity and verification data.
    let keep = [
        "workspace_id",
        "revision",
        "pose_version",
        "capture_id",
        "compared_to",
        "document_digest",
        "draft_id",
        "id",
        "state",
        "status",
        "resulting_revision",
        "verification_summary",
        "verification_error",
        "error",
        "errors",
        "message",
        "units",
        "format",
        "handle",
        "path",
        "next_cursor",
        "next_line",
        "truncated",
        "observed_job",
        "images_omitted",
        "omitted_image_labels",
    ];
    let mut projected = serde_json::Map::new();
    for key in keep {
        if let Some(value) = object.remove(key) {
            let size = serialized_len(&value);
            if size <= 2048 {
                projected.insert(key.into(), value);
            } else if let Some(text) = value.as_str() {
                projected.insert(key.into(), json!(truncate_text(text, 1024)));
            } else if key == "observed_job" {
                projected.insert(
                    key.into(),
                    json!({
                        "id": value["id"],
                        "state": value["state"],
                        "resulting_revision": value["resulting_revision"],
                    }),
                );
            } else if key == "verification_summary" {
                projected.insert(
                    key.into(),
                    json!({
                        "revision": value["revision"],
                        "part_count": value["part_count"],
                        "inspected_count": value["inspected_count"],
                        "complete": value["complete"],
                        "omitted": format!("{} bytes", size),
                    }),
                );
            } else {
                projected.insert(key.into(), json!({"omitted_bytes": size}));
            }
        }
    }
    // Bound remaining fields: keep scalar/short fields, truncate arrays and
    // oversized strings. Never include executable or mutation replay input.
    let mut budget = limit.saturating_sub(serialized_len(&Value::Object(projected.clone())));
    for (key, value) in object {
        if budget == 0 {
            projected.insert("omitted_fields".into(), json!(true));
            break;
        }
        let size = serialized_len(&value);
        if size <= budget && size <= 2048 {
            budget -= size;
            projected.insert(key, value);
        } else {
            let truncated = match value {
                Value::Array(items) => {
                    let count = items.len();
                    let take = items.len().min(4);
                    let mut bounded = items.into_iter().take(take).collect::<Vec<_>>();
                    if bounded.iter().map(serialized_len).sum::<usize>() > budget {
                        bounded.clear();
                    }
                    json!({"items": bounded, "total_items": count, "truncated": true})
                }
                Value::String(text) => json!(truncate_text(&text, budget.min(512))),
                Value::Object(map) => json!({"keys": map.len(), "truncated": true}),
                other => other,
            };
            let projected_size = serialized_len(&truncated);
            if budget >= projected_size {
                budget -= projected_size;
                projected.insert(key, truncated);
            } else {
                projected.insert(format!("{key}_omitted"), json!(size));
            }
        }
    }
    if is_error {
        projected.insert("is_error".into(), json!(true));
    }
    let read_only = is_read_only_tool(tool);
    projected.insert(
        "projection".into(),
        json!({
            "bounded": true,
            "tool": tool,
            "read_only": read_only,
            "hint": if read_only {
                "Output was bounded for context. Query this read-only tool again with narrower entities, sections, or pagination/cursor."
            } else {
                "Mutation output was bounded for context. Current state is authoritative; do not replay the mutation. Use read-only tools such as get_project, get_job or inspect to fetch details."
            }
        }),
    );
    Value::Object(projected)
}

fn largest_component(
    request: &ProviderRequest,
    provider: &dyn Provider,
) -> Result<(String, usize)> {
    let mut sizes: Vec<(&str, usize)> = vec![];
    sizes.push(("system prompt", request.system.len()));
    sizes.push((
        "tool schemas",
        serde_json::to_vec(&request.tools)
            .map(|b| b.len())
            .unwrap_or(0),
    ));
    for (index, message) in request.messages.iter().enumerate() {
        let size = serde_json::to_vec(message)
            .map(|bytes| bytes.len())
            .unwrap_or(0);
        let label = if index == 0 {
            "workspace context"
        } else if message
            .content
            .iter()
            .any(|block| matches!(block, Block::ToolResult { .. }))
        {
            "tool results"
        } else if message
            .content
            .iter()
            .any(|block| matches!(block, Block::Native { value } if value["type"] == "image"))
        {
            "images"
        } else {
            "conversation history"
        };
        sizes.push((label, size));
    }
    let bytes = provider.request_bytes(request).unwrap_or(0);
    let _ = bytes;
    let mut merged: HashMap<&str, usize> = HashMap::new();
    for (label, size) in sizes {
        *merged.entry(label).or_default() += size;
    }
    let (label, size) = merged
        .into_iter()
        .max_by_key(|(_, size)| *size)
        .unwrap_or(("request", 0));
    Ok((label.into(), size))
}

fn remedy_for(component: &str) -> &'static str {
    match component {
        "tool results" | "images" => {
            "capture fewer or smaller views, detach unnecessary references, or start a new chat/selection after the current change"
        }
        "conversation history" => {
            "start a new chat to clear older history while keeping the workspace state"
        }
        "workspace context" => "open the specific model you want to change instead of the whole assembly",
        "tool schemas" => "load fewer optional tools for this turn",
        "system prompt" => "start a new chat or reduce attached instructions",
        _ => "reduce attached images and selected entities",
    }
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .unwrap_or(0)
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated {} bytes]", &text[..end], text.len() - end)
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        credentials::Secret,
        provider::{Message, OpenRouter, Role},
    };
    use tokio::sync::watch;

    fn cloud() -> OpenRouter {
        OpenRouter::managed(Secret::new("test-secret".into()).unwrap()).unwrap()
    }
    fn request() -> ProviderRequest {
        ProviderRequest {
            system: "system".into(),
            messages: vec![
                Message::text(Role::User, "workspace".into()),
                Message::text(Role::User, "prompt".into()),
            ],
            tools: vec![],
            max_tokens: 100,
            conversation_id: None,
            turn_id: None,
            hint: None,
        }
    }
    fn capture(r: &mut ProviderRequest, id: &str, data: String) {
        r.messages.push(Message {
            role: Role::Assistant,
            content: vec![Block::ToolUse {
                id: id.into(),
                name: "capture_views".into(),
                input: json!({"workspace_id":"ws","revision":"r1","pose_version":1}),
            }],
        });
        r.messages.push(Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                tool_use_id: id.into(),
                is_error: false,
                result: json!({"capture_id":id,"workspace_id":"ws","revision":"r1","pose_version":1,"images":[{"label":"front","mime_type":"image/png","data":data}]}),
            }],
        });
    }
    #[test]
    fn duplicate_reads_keep_the_latest_and_distinct_revisions() {
        let mut r = request();
        let mut names = HashMap::new();
        for (id, revision) in [("first", "a"), ("changed", "b"), ("latest", "a")] {
            names.insert(id.to_string(), "get_native_document".to_string());
            r.messages.push(Message {
                role: Role::User,
                content: vec![Block::ToolResult {
                    tool_use_id: id.into(),
                    result: json!({"revision":revision,"document":"x".repeat(9000)}),
                    is_error: false,
                }],
            });
        }
        compact_duplicate_reads(&mut r, &names);
        for (i, message) in r.messages[2..].iter().enumerate() {
            let Block::ToolResult { result, .. } = &message.content[0] else {
                panic!()
            };
            if i == 0 {
                assert_eq!(result["identical_to_tool_call"], "latest");
                assert_eq!(result["revision"], "a");
                assert!(result.get("document").is_none());
            } else {
                assert_eq!(result["document"].as_str().unwrap().len(), 9000);
            }
        }
    }

    async fn fit_default(
        r: &mut ProviderRequest,
        prompt: usize,
        p: &dyn Provider,
        budget: usize,
    ) -> Result<usize> {
        let mut compactor = Compactor::new();
        let (_, mut cancel) = watch::channel(false);
        let mut prompt = prompt;
        fit(r, &mut prompt, p, budget, None, &mut compactor, &mut cancel)
            .await
            .map(|outcome| outcome.bytes)
    }

    #[test]
    fn old_reads_shrink_rarely_and_replaced_revisions_go_first() {
        let read = |id: &str, revision: &str| {
            [
                Message {
                    role: Role::Assistant,
                    content: vec![Block::ToolUse {
                        id: id.into(),
                        name: "get_native_document".into(),
                        input: json!({"workspace_id": "ws"}),
                    }],
                },
                Message {
                    role: Role::User,
                    content: vec![Block::ToolResult {
                        tool_use_id: id.into(),
                        result: json!({"workspace_id":"ws","revision":revision,"targeted":id.repeat(20_000)}),
                        is_error: false,
                    }],
                },
            ]
        };
        let mut r = request();
        // The oldest read is of the revision a later edit went back to.
        for (id, revision) in [("a", "new"), ("b", "old"), ("c", "new"), ("d", "new")] {
            r.messages.extend(read(id, revision));
        }
        let kept = |r: &ProviderRequest| {
            r.messages
                .iter()
                .flat_map(|message| &message.content)
                .filter_map(|block| match block {
                    Block::ToolResult {
                        tool_use_id,
                        result,
                        ..
                    } if result.get("targeted").is_some() => Some(tool_use_id.as_str()),
                    _ => None,
                })
                .collect::<String>()
        };
        let compactor = Compactor::new();
        let size = estimate_tokens(&r, &compactor.calibration);
        compact_old_reads(&mut r, &compactor, size, 0);
        assert_eq!(kept(&r), "abcd", "below the trigger the cached prompt stays");
        compact_old_reads(&mut r, &compactor, size - 1, size - 4000);
        assert_eq!(kept(&r), "acd");
        // Current reads only go when replaced ones do not free enough.
        compact_old_reads(&mut r, &compactor, 1, 0);
        assert_eq!(kept(&r), "d");
    }
    #[tokio::test]
    async fn cloud_keeps_latest_capture_and_call_pairs() {
        let p = cloud();
        let mut r = request();
        capture(&mut r, "old", "A".repeat(600000));
        capture(&mut r, "new", "B".repeat(600000));
        let original = r.clone();
        assert!(p.request_bytes(&r).unwrap() > 1 << 20);
        let size = fit_default(&mut r, 1, &p, 1 << 20).await.unwrap();
        let body = p.body(&r);
        assert_eq!(size, serde_json::to_vec(&body).unwrap().len());
        assert!(size <= 1 << 20);
        let m = &body["messages"];
        assert_eq!(m[3]["tool_call_id"], "old");
        assert!(m[3]["content"].as_str().unwrap().contains("images_omitted"));
        assert_eq!(m[5]["tool_call_id"], "new");
        assert_eq!(m[6]["content"][0]["text"], "front");
        assert!(
            m[6]["content"][1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .ends_with("BBBB")
        );
        assert!(p.request_bytes(&original).unwrap() > 1 << 20);
    }

    #[tokio::test]
    async fn oversized_current_capture_is_still_decodable() {
        let p = cloud();
        let mut r = request();
        let image = image::RgbImage::from_fn(800, 800, |x, y| {
            image::Rgb([(x * y) as u8, x as u8, y as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        capture(&mut r, "current", STANDARD.encode(png.into_inner()));
        let budget = 160000;
        assert!(p.request_bytes(&r).unwrap() > budget);
        assert!(fit_default(&mut r, 1, &p, budget).await.unwrap() <= budget);
        let body = p.body(&r);
        let url = body["messages"][4]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        let (mime, data) = if let Some(data) = url.strip_prefix("data:image/jpeg;base64,") {
            ("image/jpeg", data)
        } else if let Some(data) = url.strip_prefix("data:image/png;base64,") {
            ("image/png", data)
        } else {
            panic!("unexpected image URL");
        };
        let _ = mime;
        let decoded = STANDARD.decode(data).unwrap();
        let image = image::load_from_memory(&decoded).unwrap();
        assert!(image.width() <= 800 && image.height() <= 800);
    }

    #[tokio::test]
    async fn small_request_unchanged_and_required_context_never_dropped() {
        let p = cloud();
        let mut r = request();
        let before = p.body(&r);
        fit_default(&mut r, 1, &p, 1 << 20).await.unwrap();
        assert_eq!(before, p.body(&r));
        assert!(fit_default(&mut r, 1, &p, 10).await.is_err());
        assert_eq!(before, p.body(&r));
    }

    #[tokio::test]
    async fn large_old_result_keeps_revision_and_recent_error() {
        let p = cloud();
        let mut r = request();
        capture(&mut r, "old", "A".into());
        capture(&mut r, "new", "B".into());
        r.messages[3].content[0] = Block::ToolResult {
            tool_use_id: "old".into(),
            result: json!({"revision":42,"graph":"x".repeat(30000)}),
            is_error: false,
        };
        r.messages[5].content[0] = Block::ToolResult {
            tool_use_id: "new".into(),
            result: json!({"message":"invalid pose"}),
            is_error: true,
        };
        fit_default(&mut r, 1, &p, 4096).await.unwrap();
        let body = p.body(&r);
        let old: Value =
            serde_json::from_str(body["messages"][3]["content"].as_str().unwrap()).unwrap();
        assert_eq!(old["revision"], 42);
        assert!(old.get("graph").is_none());
        assert!(
            body["messages"][5]["content"]
                .as_str()
                .unwrap()
                .contains("invalid pose")
        );
    }

    #[tokio::test]
    async fn repeated_capture_reuses_encoded_cache_across_rounds() {
        let p = cloud();
        let mut r = request();
        let image = image::RgbImage::from_fn(640, 480, |x, y| {
            image::Rgb([x as u8, y as u8, (x ^ y) as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let data = STANDARD.encode(png.into_inner());
        capture(&mut r, "one", data.clone());
        let mut compactor = Compactor::new();
        let (_, mut cancel) = watch::channel(false);
        let mut prompt = 1;
        fit(
            &mut r,
            &mut prompt,
            &p,
            60_000,
            None,
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap();
        let first_variants = compactor.images.variants.len();
        // Add a second capture and compact again: the older image is retired
        // and the already-encoded variant is reused instead of re-encoded.
        capture(&mut r, "two", data);
        fit(
            &mut r,
            &mut prompt,
            &p,
            60_000,
            None,
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap();
        assert!(first_variants > 0);
        assert!(compactor.images.variants.len() >= first_variants);
    }

    #[tokio::test]
    async fn stale_superseded_capture_is_retired_before_unrelated_reference() {
        let p = cloud();
        let mut r = request();
        // A user reference and two captures at the same workspace/revision/pose.
        r.messages[1].content.push(Block::Native {
            value: json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"U".repeat(90000)}}),
        });
        capture(&mut r, "old", "O".repeat(90000));
        capture(&mut r, "new", "N".repeat(90000));
        // Update the older capture signature to be stale vs newest but also
        // ensure old images are dropped before the user reference.
        r.messages[3].content[0] = Block::ToolResult {
            tool_use_id: "old".into(),
            is_error: false,
            result: json!({"capture_id":"old","workspace_id":"ws","revision":"r1","pose_version":1,"images":[{"label":"front","mime_type":"image/png","data":"O".repeat(90000)}]}),
        };
        let budget = p.request_bytes(&r).unwrap().saturating_sub(50000);
        fit_default(&mut r, 1, &p, budget).await.unwrap();
        let old = match &r.messages[3].content[0] {
            Block::ToolResult { result, .. } => result,
            _ => panic!(),
        };
        assert!(old.get("images").is_none());
        // User reference survives stale-capture retirement.
        let user = &r.messages[1].content;
        assert!(
            user.iter()
                .any(|block| matches!(block, Block::Native{value} if value["type"] == "image"))
        );
    }

    #[tokio::test]
    async fn history_groups_remove_oldest_whole_exchange() {
        let p = cloud();
        let mut r = request();
        r.messages.insert(
            1,
            Message::text(Role::User, format!("old question {}", "x".repeat(4000))),
        );
        r.messages.insert(
            2,
            Message::text(Role::Assistant, format!("old answer {}", "y".repeat(4000))),
        );
        r.messages
            .insert(3, Message::text(Role::User, "newer question".into()));
        r.messages
            .insert(4, Message::text(Role::Assistant, "newer answer".into()));
        let prompt = 5;
        let budget = p.request_bytes(&r).unwrap().saturating_sub(4500);
        let mut compactor = Compactor::new();
        let (_, mut cancel) = watch::channel(false);
        let mut prompt = prompt;
        fit(
            &mut r,
            &mut prompt,
            &p,
            budget,
            None,
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap();
        assert!(prompt <= 4);
        let texts = r
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(texts.iter().any(|text| text.contains("newer question")));
        assert!(!texts.iter().any(|text| text.contains("old question")));
        assert!(!texts.iter().any(|text| text.contains("old answer")));
    }

    #[tokio::test]
    async fn oversized_latest_read_only_result_is_bounded_with_hint() {
        let p = cloud();
        let mut r = request();
        r.messages.push(Message {
            role: Role::Assistant,
            content: vec![Block::ToolUse {
                id: "graph".into(),
                name: "native_graph".into(),
                input: json!({}),
            }],
        });
        r.messages.push(Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                tool_use_id: "graph".into(),
                is_error: false,
                result: json!({"revision":"r1","graph": "g".repeat(30000), "nodes": vec![json!({"id":"n","data":"x".repeat(1000)}); 30]}),
            }],
        });
        fit_default(&mut r, 1, &p, 4096).await.unwrap();
        let result = match &r.messages.last().unwrap().content[0] {
            Block::ToolResult { result, .. } => result,
            _ => panic!(),
        };
        assert_eq!(result["revision"], "r1");
        assert!(result["projection"]["bounded"].as_bool().unwrap());
        assert!(
            result["projection"]["hint"]
                .as_str()
                .unwrap()
                .contains("read-only")
        );
    }

    #[tokio::test]
    async fn mutation_result_projection_never_suggests_replay() {
        let p = cloud();
        let mut r = request();
        r.messages.push(Message {
            role: Role::Assistant,
            content: vec![Block::ToolUse {
                id: "build".into(),
                name: "build".into(),
                input: json!({}),
            }],
        });
        r.messages.push(Message {
            role: Role::User,
            content: vec![Block::ToolResult {
                tool_use_id: "build".into(),
                is_error: false,
                result: json!({"revision":"r1","observed_job":{"state":"succeeded","resulting_revision":"r1"},"verification":{"big":"v".repeat(20000)}}),
            }],
        });
        fit_default(&mut r, 1, &p, 4096).await.unwrap();
        let result = match &r.messages.last().unwrap().content[0] {
            Block::ToolResult { result, .. } => result,
            _ => panic!(),
        };
        let hint = result["projection"]["hint"].as_str().unwrap();
        assert!(hint.contains("do not replay"));
    }

    #[tokio::test]
    async fn token_budget_is_enforced_independently_of_bytes() {
        let p = cloud();
        let mut r = request();
        r.messages[0] = Message::text(Role::User, "w".repeat(800));
        r.messages.insert(
            1,
            Message::text(Role::User, "old history question ".repeat(200)),
        );
        r.messages.insert(
            2,
            Message::text(Role::Assistant, "old history answer ".repeat(200)),
        );
        let mut prompt = 3;
        let mut compactor = Compactor::new();
        let (_, mut cancel) = watch::channel(false);
        let outcome = fit(
            &mut r,
            &mut prompt,
            &p,
            1 << 20,
            Some(500),
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap();
        assert!(outcome.token_estimate <= 500);
        assert!(outcome.bytes < 1 << 20);
    }

    #[tokio::test]
    async fn large_request_error_names_largest_component_and_remedy() {
        let p = cloud();
        let mut r = request();
        r.messages[0] = Message::text(Role::User, "w".repeat(20000));
        let mut compactor = Compactor::new();
        let (_, mut cancel) = watch::channel(false);
        let mut prompt = 1;
        let error = fit(
            &mut r,
            &mut prompt,
            &p,
            10,
            None,
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "AGENT_LIMIT");
        assert!(error.to_string().contains("workspace context"));
        assert!(error.to_string().contains("Try"));
    }

    #[tokio::test]
    async fn cancellation_is_checked_before_image_encoding() {
        let p = cloud();
        let mut r = request();
        let image = image::RgbImage::from_fn(640, 480, |x, y| {
            image::Rgb([x as u8, y as u8, (x ^ y) as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        capture(&mut r, "current", STANDARD.encode(png.into_inner()));
        let mut compactor = Compactor::new();
        let (_send, mut cancel) = watch::channel(true);
        let mut prompt = 1;
        let error = fit(
            &mut r,
            &mut prompt,
            &p,
            10_000,
            None,
            &mut compactor,
            &mut cancel,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "CANCELLED");
        assert!(compactor.images.variants.is_empty());
    }

    #[test]
    fn image_encoding_handles_transparency_and_aspect_ratio() {
        let mut image = image::RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 0]));
        for pixel in image.pixels_mut() {
            pixel[3] = 128;
        }
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let (_, encoded) = encode_variant(&png, "image/png", 100).unwrap();
        let decoded = image::load_from_memory(&encoded).unwrap();
        assert_eq!(decoded.width(), 100);
        assert!(decoded.height() <= 50 && decoded.height() >= 48);
    }
}
