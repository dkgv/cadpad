//! Incremental Cadpad Cloud assistant transport: negotiated capabilities,
//! binary part uploads and idempotent round submissions. Small text requests
//! stay on the legacy single POST path; any capability/404/503 failure falls
//! back safely to that path.
use base64::{Engine, engine::general_purpose::STANDARD};
use cadpad_core::{Error, Result};
use futures_util::StreamExt;
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, watch};

const SMALL_TEXT_BYTES: usize = 64 * 1024;
const BATCH_PART_MAX_BYTES: usize = 64 * 1024;
const BATCH_TOTAL_MAX_BYTES: usize = 256 * 1024;
const UPLOAD_CONCURRENCY: usize = 3;
const MAX_UPLOAD_RETRIES: u32 = 4;
const MIN_SHRUNK_CHUNK: usize = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CAPABILITY_TTL: Duration = Duration::from_secs(600);
const CAPABILITY_FAILURE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Capabilities {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub incremental: bool,
    #[serde(default)]
    pub json_parts: bool,
    pub max_body_bytes: usize,
    pub max_chunk_bytes: usize,
    pub max_part_bytes: usize,
    pub max_assembled_bytes: usize,
    pub max_parts: usize,
    pub max_manifest_bytes: usize,
    pub ttl_seconds: u64,
    #[serde(default)]
    pub supported_encodings: Vec<String>,
    #[serde(default)]
    pub image_processing: bool,
}

#[derive(Clone, Debug)]
struct CachedCapabilities {
    capabilities: Option<Capabilities>,
    fetched: Instant,
}

static CAPABILITY_CACHE: OnceLock<Mutex<HashMap<String, CachedCapabilities>>> = OnceLock::new();

#[derive(Default)]
pub(super) struct IncrementalState {
    session: Option<Session>,
    next_sequence: u32,
    uploaded: HashSet<String>,
    /// SHA-256 of the base64 data URL -> raw image digest, avoids decoding the
    /// same capture again on every round of a turn.
    encoded_digest: HashMap<String, String>,
}

struct Session {
    id: String,
    conversation_id: String,
    turn_id: String,
    expires_at: Instant,
}

#[derive(Clone)]
struct Part {
    digest: String,
    mime: String,
    raw: Vec<u8>,
}

struct MissingPart {
    digest: String,
    chunk_count: usize,
    missing_chunks: Vec<usize>,
}

pub(super) async fn decide(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
    encoded_len: usize,
    image_count: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<Capabilities>> {
    let has_session = state.lock().await.session.is_some();
    // Small text turns stay on the existing single POST path without even a
    // capability probe.
    let wants_incremental = has_session
        || encoded_len > SMALL_TEXT_BYTES
        || (image_count > 0 && encoded_len > SMALL_TEXT_BYTES / 2);
    if !wants_incremental {
        return Ok(None);
    }
    let capabilities = match fetch_capabilities(client, base_url, key, cancel).await? {
        Some(caps) if caps.incremental && caps.version >= 1 => caps,
        _ => return Ok(None),
    };
    Ok(Some(capabilities))
}

async fn fetch_capabilities(
    client: &Client,
    base_url: &str,
    key: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<Capabilities>> {
    let cache = CAPABILITY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let cache = cache.lock().await;
        if let Some(entry) = cache.get(base_url) {
            let ttl = if entry.capabilities.is_some() {
                CAPABILITY_TTL
            } else {
                CAPABILITY_FAILURE_TTL
            };
            if entry.fetched.elapsed() < ttl {
                return Ok(entry.capabilities.clone());
            }
        }
    }
    let url = format!("{}/v1/chat/capabilities", base_url.trim_end_matches('/'));
    let request = client
        .get(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key));
    let response = match send_cancel(request, cancel).await {
        Ok(response) => response,
        Err(error) if error.code() == "CANCELLED" => return Err(error),
        Err(_) => {
            cache.lock().await.insert(
                base_url.to_string(),
                CachedCapabilities {
                    capabilities: None,
                    fetched: Instant::now(),
                },
            );
            return Ok(None);
        }
    };
    let capabilities =
        if response.status().is_success() {
            response.json::<Capabilities>().await.ok().filter(|caps| {
                caps.version >= 1 && caps.max_body_bytes > 0 && caps.max_chunk_bytes > 0
            })
        } else {
            // 404/405/501/503 on an older server means "use legacy POST"; auth
            // failures must still surface from the actual request path.
            None
        };
    cache.lock().await.insert(
        base_url.to_string(),
        CachedCapabilities {
            capabilities: capabilities.clone(),
            fetched: Instant::now(),
        },
    );
    Ok(capabilities)
}

fn sensitive_bearer(key: &str) -> reqwest::header::HeaderValue {
    let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
        .unwrap_or_else(|_| reqwest::header::HeaderValue::from_static(""));
    value.set_sensitive(true);
    value
}

/// Send one incremental round. Returns `Ok(None)` when the server can no
/// longer accept the incremental protocol before any round was dispatched and
/// the caller should fall back to the legacy path; otherwise returns the
/// streaming provider response.
pub(super) async fn send_round(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
    caps: &Capabilities,
    request: &crate::provider::ProviderRequest,
    body: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<Response>> {
    let mut attempt = 0;
    loop {
        check_cancel(cancel)?;
        match send_round_once(client, base_url, key, state, caps, request, body, cancel).await {
            Ok(response) => return Ok(Some(response)),
            Err(SendFailure::SessionExpired) if attempt == 0 => {
                // The server confirmed no round was dispatched; rebuild from
                // local request state in a fresh turn session once.
                let mut guard = state.lock().await;
                guard.session = None;
                guard.uploaded.clear();
                guard.next_sequence = 0;
                guard.encoded_digest.clear();
                drop(guard);
                attempt += 1;
            }
            Err(SendFailure::SessionExpired) => {
                return Err(Error::domain(
                    "LLM_UNAVAILABLE",
                    "The assistant upload session expired before dispatch; start the turn again",
                ));
            }
            Err(SendFailure::LegacyFallback) => return Ok(None),
            Err(SendFailure::Error(error)) => {
                if error.code() == "CANCELLED" {
                    cancel_remote_turn(client, base_url, key, state).await;
                }
                return Err(error);
            }
        }
    }
}

enum SendFailure {
    SessionExpired,
    LegacyFallback,
    Error(Error),
}
impl From<Error> for SendFailure {
    fn from(value: Error) -> Self {
        SendFailure::Error(value)
    }
}

async fn send_round_once(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
    caps: &Capabilities,
    request: &crate::provider::ProviderRequest,
    body: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Response, SendFailure> {
    ensure_session(state, client, base_url, key, caps, request, cancel).await?;

    // Transform every data URL into an immutable part reference, reusing the
    // per-turn digest map. Only newly referenced parts are checked/uploaded.
    let (mut manifest_body, mut parts) = {
        let mut guard = state.lock().await;
        transform_manifest(body, &mut guard)?
    };
    if !caps.supported_encodings.is_empty()
        && !caps
            .supported_encodings
            .iter()
            .any(|encoding| encoding == "binary")
    {
        return Err(SendFailure::LegacyFallback);
    }
    if !caps.image_processing
        && (!parts.is_empty() || super::openrouter::request_image_count(request) > 0)
    {
        return Err(SendFailure::LegacyFallback);
    }
    if caps.json_parts {
        reference_json(&mut manifest_body, &mut parts)?;
    }
    if parts.len() > caps.max_parts && caps.json_parts {
        return Err(SendFailure::LegacyFallback);
    }
    if parts.len() > caps.max_parts {
        return Err(Error::domain(
            "AGENT_LIMIT",
            format!(
                "The request references {} parts, above the negotiated limit of {}. Try fewer images.",
                parts.len(),
                caps.max_parts
            ),
        )
        .into());
    }
    if let Some(largest) = parts.iter().max_by_key(|part| part.raw.len()) {
        if largest.raw.len() > caps.max_part_bytes {
            return Err(Error::domain(
                "AGENT_LIMIT",
                format!(
                    "An input part is {} bytes, above the negotiated {} byte part limit.",
                    largest.raw.len(),
                    caps.max_part_bytes
                ),
            )
            .into());
        }
    }
    let total_bytes = parts.iter().map(|part| part.raw.len() as u64).sum::<u64>();
    if total_bytes > caps.max_assembled_bytes as u64 {
        return Err(Error::domain(
            "AGENT_LIMIT",
            format!(
                "Referenced parts total {} bytes, above the negotiated {} byte assembled limit. Try fewer or smaller views.",
                total_bytes, caps.max_assembled_bytes
            ),
        )
        .into());
    }
    let (session_id, sequence) = {
        let guard = state.lock().await;
        let session_id = guard
            .session
            .as_ref()
            .map(|session| session.id.clone())
            .ok_or_else(|| Error::domain("LLM_UNAVAILABLE", "Assistant session disappeared"))?;
        (session_id, guard.next_sequence + 1)
    };
    let round_id = uuid::Uuid::new_v4().to_string();
    let idempotency = stable_idempotency_key(&request.turn_id, &round_id);
    let max_tokens = manifest_body
        .get("max_tokens")
        .cloned()
        .unwrap_or(json!(16384));
    // Server adds model/stream/provider fields.
    let manifest = json!({
        "round_id": round_id,
        "sequence": sequence,
        "idempotency_key": idempotency,
        "max_tokens": max_tokens,
        "messages": manifest_body.get("messages").cloned().unwrap_or(json!([])),
        "tools": manifest_body.get("tools").cloned().unwrap_or(json!([])),
    });
    let mut bytes = serde_json::to_vec(&manifest)
        .map_err(|_| Error::domain("LLM_PROTOCOL_ERROR", "Could not encode assistant manifest"))?;
    if bytes.len() > caps.max_manifest_bytes.min(caps.max_body_bytes) {
        // Older image-only servers may have a smaller manifest cap than POST.
        return Err(SendFailure::LegacyFallback);
    }
    let to_upload = {
        let guard = state.lock().await;
        parts
            .iter()
            .filter(|part| !guard.uploaded.contains(&part.digest))
            .cloned()
            .collect::<Vec<_>>()
    };
    if !to_upload.is_empty() {
        upload_parts(state, client, base_url, key, caps, &to_upload, cancel).await?;
    }
    state.lock().await.next_sequence = sequence;
    let url = format!(
        "{}/v1/chat/turns/{}/rounds",
        base_url.trim_end_matches('/'),
        session_id
    );
    let request_builder = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(std::mem::take(&mut bytes));
    let response = match send_cancel(request_builder, cancel).await {
        Ok(response) => response,
        Err(error) if error.code() == "CANCELLED" => {
            cancel_remote_turn(client, base_url, key, state).await;
            return Err(error.into());
        }
        Err(_) => {
            // Ambiguous timeout after a round submission must never be blindly
            // resubmitted; the backend idempotency key prevents duplicate work
            // if the user deliberately retries later.
            return Err(Error::domain(
                "LLM_UNAVAILABLE",
                "Assistant round submission timed out after it may have been dispatched; check the conversation before retrying",
            )
            .into());
        }
    };
    let status = response.status();
    if status.is_success() {
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if content_type.starts_with("text/event-stream") {
            return Ok(response);
        }
        return Err(Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Assistant backend did not return an event stream",
        )
        .into());
    }
    let code_error = response_error(response).await;
    if status == StatusCode::GONE
        || code_error.code() == "turn_expired"
        || code_error.code() == "turn_released"
    {
        let _ = code_error;
        return Err(SendFailure::SessionExpired);
    }
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
    ) {
        return Err(SendFailure::LegacyFallback);
    }
    Err(code_error.into())
}

async fn ensure_session(
    state: &Mutex<IncrementalState>,
    client: &Client,
    base_url: &str,
    key: &str,
    caps: &Capabilities,
    request: &crate::provider::ProviderRequest,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(), SendFailure> {
    let conversation = request.conversation_id.clone().unwrap_or_default();
    let turn = request.turn_id.clone().unwrap_or_default();
    {
        let mut guard = state.lock().await;
        if let Some(session) = &guard.session {
            if session.conversation_id == conversation
                && session.turn_id == turn
                && Instant::now() < session.expires_at
            {
                return Ok(());
            }
            guard.session = None;
            guard.uploaded.clear();
            guard.next_sequence = 0;
        }
    }
    let url = format!("{}/v1/chat/turns", base_url.trim_end_matches('/'));
    let body = json!({"conversation_id": conversation, "turn_id": turn});
    let builder = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .headers(crate::provider::RequestHint::headers(request.hint))
        .json(&body);
    let response = match send_cancel(builder, cancel).await {
        Ok(response) => response,
        Err(error) if error.code() == "CANCELLED" => return Err(error.into()),
        Err(_) => return Err(SendFailure::LegacyFallback),
    };
    if matches!(
        response.status(),
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Err(SendFailure::LegacyFallback);
    }
    if response.status() == StatusCode::SERVICE_UNAVAILABLE {
        return Err(SendFailure::LegacyFallback);
    }
    if !response.status().is_success() {
        return Err(response_error(response).await.into());
    }
    let value: Value = response.json().await.map_err(|_| {
        Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Assistant turn creation returned invalid JSON",
        )
    })?;
    let session_id = value["session_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .ok_or_else(|| {
            Error::domain(
                "LLM_PROTOCOL_ERROR",
                "Assistant turn response omitted session_id",
            )
        })?
        .to_string();
    let ttl = value["expires_at"]
        .as_str()
        .and_then(parse_rfc3339)
        .unwrap_or_else(|| SystemTime::now() + Duration::from_secs(caps.ttl_seconds));
    let lifetime = ttl
        .duration_since(SystemTime::now())
        .unwrap_or_else(|_| Duration::from_secs(caps.ttl_seconds.min(60)))
        .min(Duration::from_secs(caps.ttl_seconds.max(1)));
    let mut guard = state.lock().await;
    guard.session = Some(Session {
        id: session_id,
        conversation_id: conversation,
        turn_id: turn,
        expires_at: Instant::now() + lifetime.saturating_sub(Duration::from_secs(2)),
    });
    guard.uploaded.clear();
    guard.next_sequence = 0;
    Ok(())
}

fn parse_rfc3339(value: &str) -> Option<SystemTime> {
    // Minimal UTC timestamp parser for YYYY-MM-DDTHH:MM:SS(.frac)?Z.
    let bytes = value.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let num =
        |range: std::ops::Range<usize>| -> Option<i64> { value.get(range)?.parse::<i64>().ok() };
    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;
    let days_from_civil = |y: i64, m: i64, d: i64| -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86400 + hour * 3600 + minute * 60 + second;
    if secs < 0 {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
}

fn stable_idempotency_key(turn: &Option<String>, round: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(turn.as_deref().unwrap_or(""));
    hasher.update(b":");
    hasher.update(round.as_bytes());
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

// Keep short entries inline when a reference plus another upload costs more.
// Hash after image extraction so identical messages reuse the same JSON part.
fn reference_json(body: &mut Value, parts: &mut Vec<Part>) -> Result<()> {
    let mut seen: HashSet<_> = parts.iter().map(|p| p.digest.clone()).collect();
    for field in ["messages", "tools"] {
        let Some(entries) = body.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        for entry in entries {
            let raw = serde_json::to_vec(entry)?;
            if raw.len() < 256 {
                continue;
            }
            let digest = hex(&Sha256::digest(&raw));
            if seen.insert(digest.clone()) {
                parts.push(Part {
                    digest: digest.clone(),
                    mime: "application/json".into(),
                    raw,
                });
            }
            *entry = json!({"json_part":digest});
        }
    }
    Ok(())
}

fn transform_manifest(
    body: &Value,
    state: &mut IncrementalState,
) -> std::result::Result<(Value, Vec<Part>), Error> {
    let mut manifest = json!({
        "max_tokens": body.get("max_tokens").cloned().unwrap_or(json!(16384)),
        "messages": body.get("messages").cloned().unwrap_or(json!([])),
    });
    if let Some(tools) = body.get("tools") {
        manifest["tools"] = tools.clone();
    }
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    if let Some(messages) = manifest.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            replace_images_in_message(message, state, &mut parts, &mut seen)?;
        }
    }
    Ok((manifest, parts))
}

fn replace_images_in_message(
    message: &mut Value,
    state: &mut IncrementalState,
    parts: &mut Vec<Part>,
    seen: &mut HashSet<String>,
) -> std::result::Result<(), Error> {
    let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for part in content {
        let Some(object) = part.as_object_mut() else {
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("image_url") {
            continue;
        }
        let Some(image_url) = object.get_mut("image_url").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(url) = image_url
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let Some((mime, data)) =
            parse_data_url(&url).map(|(mime, data)| (mime.to_string(), data.to_string()))
        else {
            // Already a part reference or unsupported URL: let the backend
            // validate it instead of silently rewriting.
            continue;
        };
        let (mime, data) = (mime.as_str(), data.as_str());
        let url_hash = hex(&Sha256::digest(url.as_bytes()));
        let digest = if let Some(existing) = state.encoded_digest.get(&url_hash) {
            existing.clone()
        } else {
            let raw = STANDARD.decode(data).map_err(|_| {
                Error::domain(
                    "LLM_PROTOCOL_ERROR",
                    "Assistant request image is not valid base64",
                )
            })?;
            let digest = hex(&Sha256::digest(&raw));
            state.encoded_digest.insert(url_hash, digest.clone());
            if seen.insert(digest.clone()) {
                parts.push(Part {
                    digest: digest.clone(),
                    mime: mime.to_string(),
                    raw,
                });
            }
            digest
        };
        if seen.insert(digest.clone()) && !state.uploaded.contains(&digest) {
            // The digest was cached, so the raw bytes are not in memory. Decode
            // once from the request view to allow upload/resume this round.
            let raw = STANDARD.decode(data).map_err(|_| {
                Error::domain(
                    "LLM_PROTOCOL_ERROR",
                    "Assistant request image is not valid base64",
                )
            })?;
            parts.push(Part {
                digest: digest.clone(),
                mime: mime.to_string(),
                raw,
            });
        }
        image_url.clear();
        image_url.insert("url".into(), json!(format!("cadpad-part://{digest}")));
        image_url.insert("mime_type".into(), json!(mime));
    }
    Ok(())
}

fn parse_data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(";base64,")?;
    if !mime.starts_with("image/") || data.is_empty() {
        return None;
    }
    Some((mime, data))
}

async fn upload_parts(
    state: &Mutex<IncrementalState>,
    client: &Client,
    base_url: &str,
    key: &str,
    caps: &Capabilities,
    parts: &[Part],
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(), SendFailure> {
    let session_id = {
        let guard = state.lock().await;
        guard
            .session
            .as_ref()
            .map(|session| session.id.clone())
            .ok_or_else(|| Error::domain("LLM_UNAVAILABLE", "Assistant session missing"))?
    };
    let base = base_url.trim_end_matches('/');
    let missing_url = format!("{base}/v1/chat/turns/{session_id}/parts/missing");
    let safe_chunk = caps
        .max_chunk_bytes
        .min(caps.max_body_bytes.saturating_sub(4096).max(1024))
        .max(1);
    let checks = parts
        .iter()
        .map(|part| {
            json!({
                "digest": part.digest,
                "size": part.raw.len(),
                "chunk_size": safe_chunk,
            })
        })
        .collect::<Vec<_>>();
    let builder = client
        .post(missing_url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&json!({"parts": checks}));
    let response = send_with_retry(builder, cancel).await?;
    if response.status() == StatusCode::GONE {
        return Err(SendFailure::SessionExpired);
    }
    if !response.status().is_success() {
        let error = response_error(response).await;
        if error.code() == "turn_expired" || error.code() == "turn_released" {
            return Err(SendFailure::SessionExpired);
        }
        return Err(error.into());
    }
    let value: Value = response.json().await.map_err(|_| {
        Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Missing-parts response was not valid JSON",
        )
    })?;
    let by_digest: HashMap<&str, &Part> = parts
        .iter()
        .map(|part| (part.digest.as_str(), part))
        .collect();
    let mut present = Vec::new();
    if let Some(list) = value.get("present").and_then(Value::as_array) {
        for digest in list.iter().filter_map(Value::as_str) {
            present.push(digest.to_string());
        }
    }
    let mut missing = Vec::new();
    if let Some(list) = value.get("missing").and_then(Value::as_array) {
        for item in list {
            let Some(digest) = item.get("digest").and_then(Value::as_str) else {
                continue;
            };
            let Some(part) = by_digest.get(digest).copied() else {
                continue;
            };
            let chunks = item
                .get("missing_chunks")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_u64)
                        .map(|index| index as usize)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| {
                    (0..chunk_count(part.raw.len(), caps.max_chunk_bytes)).collect()
                });
            if item.get("complete").and_then(Value::as_bool) == Some(true) || chunks.is_empty() {
                present.push(digest.to_string());
                continue;
            }
            missing.push(MissingPart {
                digest: digest.to_string(),
                chunk_count: item
                    .get("chunk_count")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .unwrap_or_else(|| chunk_count(part.raw.len(), caps.max_chunk_bytes)),
                missing_chunks: chunks,
            });
        }
    }
    {
        let mut guard = state.lock().await;
        for digest in present {
            guard.uploaded.insert(digest);
        }
    }
    // Batch small single-chunk parts to save round trips.
    let mut batch_parts = Vec::new();
    let mut batch_bytes = 0usize;
    let mut chunked = Vec::new();
    for item in missing {
        let Some(part) = by_digest.get(item.digest.as_str()).copied() else {
            continue;
        };
        let single_chunk = item.chunk_count == 1
            && item.missing_chunks == vec![0]
            && part.raw.len() <= BATCH_PART_MAX_BYTES;
        if single_chunk && batch_bytes + part.raw.len() <= BATCH_TOTAL_MAX_BYTES {
            batch_bytes += part.raw.len();
            batch_parts.push(part.clone());
        } else {
            chunked.push((item, part.clone()));
        }
    }
    if !batch_parts.is_empty() {
        upload_batch(state, client, base, key, &session_id, &batch_parts, cancel).await?;
    }
    if !chunked.is_empty() {
        let uploaded = async {
            let futures = chunked.into_iter().map(|(item, part)| {
                let client = client.clone();
                let base = base.to_string();
                let key = key.to_string();
                let session_id = session_id.clone();
                let caps = caps.clone();
                let cancel = cancel.clone();
                async move {
                    upload_chunked_part(
                        &client,
                        &base,
                        &key,
                        &session_id,
                        &caps,
                        &item,
                        &part,
                        cancel,
                    )
                    .await
                    .map(|digest| digest)
                }
            });
            let mut stream =
                futures_util::stream::iter(futures).buffer_unordered(UPLOAD_CONCURRENCY);
            let mut completed = Vec::new();
            while let Some(result) = stream.next().await {
                completed.push(result?);
            }
            Ok::<Vec<String>, SendFailure>(completed)
        }
        .await?;
        let mut guard = state.lock().await;
        for digest in uploaded {
            guard.uploaded.insert(digest);
        }
    }
    Ok(())
}

async fn upload_batch(
    state: &Mutex<IncrementalState>,
    client: &Client,
    base: &str,
    key: &str,
    session_id: &str,
    parts: &[Part],
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(), SendFailure> {
    let body = json!({
        "parts": parts.iter().map(|part| json!({
            "digest": part.digest,
            "mime_type": part.mime,
            "encoding": "base64",
            "data": STANDARD.encode(&part.raw),
        })).collect::<Vec<_>>()
    });
    let url = format!("{base}/v1/chat/turns/{session_id}/parts/batch");
    let builder = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body);
    let response = send_with_retry(builder, cancel).await?;
    if response.status() == StatusCode::GONE {
        return Err(SendFailure::SessionExpired);
    }
    if !response.status().is_success() {
        let error = response_error(response).await;
        if error.code() == "turn_expired" || error.code() == "turn_released" {
            return Err(SendFailure::SessionExpired);
        }
        return Err(error.into());
    }
    let value: Value = response.json().await.unwrap_or(Value::Null);
    let mut completed = Vec::new();
    for item in value
        .get("parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item.get("complete").and_then(Value::as_bool) == Some(true) {
            if let Some(digest) = item.get("digest").and_then(Value::as_str) {
                completed.push(digest.to_string());
            }
        }
    }
    if completed.len() != parts.len() {
        // Every batch upload response is expected to acknowledge each part.
        return Err(Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Assistant batch upload did not acknowledge every part",
        )
        .into());
    }
    let mut guard = state.lock().await;
    for digest in completed {
        guard.uploaded.insert(digest);
    }
    Ok(())
}

fn chunk_count(size: usize, chunk_size: usize) -> usize {
    size.div_ceil(chunk_size.max(1)).max(1)
}

async fn upload_chunked_part(
    client: &Client,
    base: &str,
    key: &str,
    session_id: &str,
    caps: &Capabilities,
    missing: &MissingPart,
    part: &Part,
    mut cancel: watch::Receiver<bool>,
) -> std::result::Result<String, SendFailure> {
    let safe_chunk = caps
        .max_chunk_bytes
        .min(caps.max_body_bytes.saturating_sub(4096).max(1024))
        .max(1);
    let mut chunk_size = safe_chunk.min(part.raw.len().max(1));
    let mut reductions = 0;
    let mut chunk_total = chunk_count(part.raw.len(), safe_chunk).max(missing.chunk_count);
    let mut pending = missing.missing_chunks.clone();
    if pending.is_empty() {
        pending = (0..chunk_total).collect();
    }
    loop {
        let mut sent_any = false;
        let mut restart = false;
        for chunk_index in pending.iter().copied() {
            let start = chunk_index.saturating_mul(chunk_size);
            let end = (start + chunk_size).min(part.raw.len());
            if chunk_index >= chunk_total || start >= part.raw.len() || end <= start {
                if sent_any || reductions >= 3 || chunk_size <= MIN_SHRUNK_CHUNK {
                    return Err(Error::domain(
                        "LLM_PROTOCOL_ERROR",
                        "Assistant upload chunking was inconsistent with the part size",
                    )
                    .into());
                }
                chunk_size = (chunk_size / 2).max(MIN_SHRUNK_CHUNK);
                reductions += 1;
                chunk_total = chunk_count(part.raw.len(), chunk_size);
                pending = (0..chunk_total).collect();
                restart = true;
                break;
            }
            let data = part.raw[start..end].to_vec();
            let url = format!(
                "{base}/v1/chat/turns/{session_id}/parts/{}/chunks/{chunk_index}",
                part.digest
            );
            let builder = client
                .put(url)
                .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
                .header(reqwest::header::CONTENT_TYPE, &part.mime)
                .header("X-Cadpad-Part-Size", part.raw.len().to_string())
                .header("X-Cadpad-Chunk-Count", chunk_total.to_string())
                .header("X-Cadpad-Chunk-Size", chunk_size.to_string())
                .body(data);
            let response = match send_upload(builder, &mut cancel).await {
                Ok(response) => response,
                Err(UploadError::Cancelled) => {
                    return Err(Error::domain("CANCELLED", "Agent stopped").into());
                }
                Err(UploadError::Network) => {
                    return Err(Error::domain(
                        "LLM_UNAVAILABLE",
                        "Assistant part upload connection failed; retry the turn",
                    )
                    .into());
                }
            };
            if response.status() == StatusCode::GONE {
                return Err(SendFailure::SessionExpired);
            }
            if response.status() == StatusCode::PAYLOAD_TOO_LARGE {
                if sent_any || reductions >= 3 || chunk_size <= MIN_SHRUNK_CHUNK {
                    return Err(Error::domain(
                        "AGENT_LIMIT",
                        "The server rejected an assistant upload chunk as too large; attachment was not sent.",
                    )
                    .into());
                }
                chunk_size = (chunk_size / 2).max(MIN_SHRUNK_CHUNK);
                reductions += 1;
                chunk_total = chunk_count(part.raw.len(), chunk_size);
                pending = (0..chunk_total).collect();
                restart = true;
                break;
            }
            if !response.status().is_success() {
                let error = response_error(response).await;
                if error.code() == "turn_expired" || error.code() == "turn_released" {
                    return Err(SendFailure::SessionExpired);
                }
                return Err(error.into());
            }
            sent_any = true;
            let value: Value = response.json().await.unwrap_or(Value::Null);
            if value.get("complete").and_then(Value::as_bool) == Some(true) {
                return Ok(part.digest.clone());
            }
        }
        if !restart {
            return Err(Error::domain(
                "LLM_PROTOCOL_ERROR",
                "Assistant part upload did not reach complete state",
            )
            .into());
        }
    }
}

async fn send_with_retry(
    builder: reqwest::RequestBuilder,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Response, SendFailure> {
    let mut attempt = 0;
    loop {
        check_cancel(cancel)?;
        let Some(clone) = builder.try_clone() else {
            return Err(
                Error::domain("LLM_PROTOCOL_ERROR", "Request body is not retryable").into(),
            );
        };
        let response = match send_cancel_once(clone, cancel).await {
            Ok(response) => response,
            Err(error) if error.code() == "CANCELLED" => return Err(error.into()),
            Err(_) if attempt < MAX_UPLOAD_RETRIES => {
                backoff(attempt, None, cancel).await?;
                attempt += 1;
                continue;
            }
            Err(_) => {
                return Err(Error::domain(
                    "LLM_UNAVAILABLE",
                    "Assistant upload connection failed after retries",
                )
                .into());
            }
        };
        let status = response.status();
        let retryable = status == StatusCode::REQUEST_TIMEOUT
            || status == StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error();
        if retryable && status != StatusCode::PAYLOAD_TOO_LARGE && attempt < MAX_UPLOAD_RETRIES {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs);
            backoff(attempt, retry_after, cancel).await?;
            attempt += 1;
            continue;
        }
        return Ok(response);
    }
}

async fn send_upload(
    builder: reqwest::RequestBuilder,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Response, UploadError> {
    // Use the same bounded retry/backoff; 413 is surfaced for chunk shrinking.
    let mut attempt = 0;
    loop {
        if *cancel.borrow() {
            return Err(UploadError::Cancelled);
        }
        let Some(clone) = builder.try_clone() else {
            return Err(UploadError::Network);
        };
        let response = match send_cancel_once(clone, cancel).await {
            Ok(response) => response,
            Err(error) if error.code() == "CANCELLED" => return Err(UploadError::Cancelled),
            Err(_) if attempt < MAX_UPLOAD_RETRIES => {
                if backoff(attempt, None, cancel).await.is_err() {
                    return Err(UploadError::Cancelled);
                }
                attempt += 1;
                continue;
            }
            Err(_) => return Err(UploadError::Network),
        };
        let status = response.status();
        if status == StatusCode::PAYLOAD_TOO_LARGE || status == StatusCode::GONE {
            return Ok(response);
        }
        let retryable = status == StatusCode::REQUEST_TIMEOUT
            || status == StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error();
        if retryable && attempt < MAX_UPLOAD_RETRIES {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs);
            if backoff(attempt, retry_after, cancel).await.is_err() {
                return Err(UploadError::Cancelled);
            }
            attempt += 1;
            continue;
        }
        return Ok(response);
    }
}

enum UploadError {
    Cancelled,
    Network,
}

async fn backoff(
    attempt: u32,
    retry_after: Option<Duration>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<()> {
    let base = 100u64.saturating_mul(1u64 << attempt.min(5));
    let jitter = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64 % 50)
        .unwrap_or(0);
    let delay = retry_after
        .unwrap_or(Duration::from_millis(base.saturating_add(jitter)))
        .min(Duration::from_secs(5));
    tokio::select! {
        _ = tokio::time::sleep(delay) => Ok(()),
        _ = cancel.changed() => {
            if *cancel.borrow() {
                Err(Error::domain("CANCELLED", "Agent stopped"))
            } else {
                Ok(())
            }
        }
    }
}

async fn send_cancel(
    builder: reqwest::RequestBuilder,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Response> {
    let response = send_cancel_once(builder, cancel).await?;
    if !response.status().is_success() && response.status() != StatusCode::SERVICE_UNAVAILABLE {
        return Ok(response);
    }
    Ok(response)
}

async fn send_cancel_once(
    builder: reqwest::RequestBuilder,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Response> {
    if *cancel.borrow() {
        return Err(Error::domain("CANCELLED", "Agent stopped"));
    }
    let fut = builder.timeout(REQUEST_TIMEOUT).send();
    tokio::select! {
        response = fut => response.map_err(|_| Error::domain("LLM_UNAVAILABLE", "Assistant transport connection failed")),
        _ = cancel.changed() => Err(Error::domain("CANCELLED", "Agent stopped")),
    }
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() {
        Err(Error::domain("CANCELLED", "Agent stopped"))
    } else {
        Ok(())
    }
}

pub(super) async fn response_error(response: Response) -> Error {
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    let code = body["error"]["code"].as_str().unwrap_or("");
    let message = body["error"]["message"]
        .as_str()
        .filter(|value| !value.is_empty());
    let mapped = match code {
        "insufficient_credits" | "credit_charge_failed" => "INSUFFICIENT_CREDITS",
        // The runner answers once without tools, then reports AGENT_LIMIT.
        "turn_token_budget" => crate::runner::TURN_BUDGET,
        "llm_rate_limited" => "LLM_RATE_LIMITED",
        "unauthorized" if status == StatusCode::UNAUTHORIZED => "LLM_AUTHENTICATION_FAILED",
        "account_missing" => "LLM_FORBIDDEN",
        "payload_too_large" | "context_too_large" | "manifest_too_large" | "turn_storage_limit" => {
            "AGENT_LIMIT"
        }
        _ => error_code_for_status(status),
    };
    Error::domain(
        mapped,
        message
            .map(str::to_string)
            .unwrap_or_else(|| format!("Assistant transport returned HTTP {}", status.as_u16())),
    )
}

fn error_code_for_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::FORBIDDEN => "LLM_FORBIDDEN",
        StatusCode::UNAUTHORIZED => "LLM_UNAVAILABLE",
        StatusCode::PAYMENT_REQUIRED => "INSUFFICIENT_CREDITS",
        StatusCode::TOO_MANY_REQUESTS => "LLM_RATE_LIMITED",
        StatusCode::PAYLOAD_TOO_LARGE => "AGENT_LIMIT",
        _ => "LLM_UNAVAILABLE",
    }
}

async fn cancel_remote_turn(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
) {
    let session_id = {
        let guard = state.lock().await;
        guard.session.as_ref().map(|session| session.id.clone())
    };
    let Some(session_id) = session_id else {
        return;
    };
    let url = format!(
        "{}/v1/chat/turns/{}/cancel",
        base_url.trim_end_matches('/'),
        session_id
    );
    let builder = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .timeout(Duration::from_secs(3));
    let _ = builder.send().await;
}

pub(super) async fn cancel_turn(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
) {
    cancel_remote_turn(client, base_url, key, state).await;
}

pub(super) async fn release(
    client: &Client,
    base_url: &str,
    key: &str,
    state: &Mutex<IncrementalState>,
) {
    let session_id = {
        let mut guard = state.lock().await;
        guard.uploaded.clear();
        guard.encoded_digest.clear();
        guard.next_sequence = 0;
        guard.session.take().map(|session| session.id)
    };
    let Some(session_id) = session_id else {
        return;
    };
    let url = format!(
        "{}/v1/chat/turns/{}",
        base_url.trim_end_matches('/'),
        session_id
    );
    let builder = client
        .delete(url)
        .header(reqwest::header::AUTHORIZATION, sensitive_bearer(key))
        .timeout(Duration::from_secs(3));
    let _ = builder.send().await;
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
