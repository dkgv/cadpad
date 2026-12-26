mod incremental;
mod openrouter;
pub use openrouter::OpenRouter;

use crate::credentials::Secret;
use async_trait::async_trait;
use cadpad_core::{Error, Result, tools::ToolSpec};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, watch};

pub type EmitText = Arc<dyn Fn(String) + Send + Sync>;

/// Last moment the model produced text, thinking, or streamed tool input.
///
/// A turn's time limit is measured from this instant, so output keeps the turn alive.
#[derive(Clone)]
pub struct OutputClock {
    last: Arc<Mutex<Instant>>,
    wake: Arc<Notify>,
}
impl OutputClock {
    pub fn new() -> Self {
        Self {
            last: Arc::new(Mutex::new(Instant::now())),
            wake: Arc::new(Notify::new()),
        }
    }

    pub fn touch(&self) {
        *self.last.lock().unwrap() = Instant::now();
        self.wake.notify_waiters();
    }

    /// Resolves after `limit` with no [`touch`](Self::touch).
    pub async fn idle(&self, limit: Duration) {
        loop {
            let remaining = limit.saturating_sub(self.last.lock().unwrap().elapsed());
            if remaining.is_zero() {
                return;
            }
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(remaining) => {
                    if self.last.lock().unwrap().elapsed() >= limit {
                        return;
                    }
                }
            }
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    Native {
        value: Value,
    },
    ToolResult {
        tool_use_id: String,
        result: Value,
        is_error: bool,
    },
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}
impl Message {
    pub fn text(role: Role, text: String) -> Self {
        Self {
            role,
            content: vec![Block::Text { text }],
        }
    }
}
#[derive(Clone)]
pub struct ProviderRequest {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    /// Client conversation ID, sent to Cadpad Cloud to group archived exchanges.
    pub conversation_id: Option<String>,
    /// Assistant turn ID, sent to Cadpad Cloud to attach response feedback.
    pub turn_id: Option<String>,
    /// What the turn is for, so Cadpad Cloud can choose a model for plan work.
    pub hint: Option<RequestHint>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestHint {
    /// `plan` or `plan_step`.
    pub kind: &'static str,
    /// An earlier attempt at the same step failed.
    pub retry: bool,
}
impl RequestHint {
    pub fn of(mode: &crate::plan::TurnMode) -> Option<Self> {
        use crate::plan::TurnMode;
        match mode {
            TurnMode::Normal | TurnMode::Compact => None,
            TurnMode::Plan => Some(Self {
                kind: "plan",
                retry: false,
            }),
            TurnMode::PlanStep { retry, .. } => Some(Self {
                kind: "plan_step",
                retry: *retry,
            }),
        }
    }
    /// Headers rather than body fields: a server that does not know them
    /// ignores them, while an unknown body field is refused.
    pub(crate) fn headers(hint: Option<Self>) -> reqwest::header::HeaderMap {
        use reqwest::header::{HeaderMap, HeaderValue};
        let mut headers = HeaderMap::new();
        if let Some(hint) = hint {
            headers.insert(
                "x-cadpad-request-kind",
                HeaderValue::from_static(hint.kind),
            );
            if hint.retry {
                headers.insert("x-cadpad-request-retry", HeaderValue::from_static("true"));
            }
        }
        headers
    }
}
#[derive(Clone, Debug)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// Part of `input_tokens` read from the provider's prompt cache (billed at a fraction).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub cached_input_tokens: u64,
    /// Prompt size of the latest model request: how full the context is. Not summed.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub context_tokens: u64,
    /// Prompt the next message starts with: the conversation so far as it will
    /// be resent, without the message itself. Not summed.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_message_tokens: u64,
    /// The model's context window, when the backend reports it. Not summed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// What one message may use in uncached input plus output, when capped. Not summed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_budget: Option<u64>,
}
fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}
impl TokenUsage {
    pub fn total(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
    pub fn add(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        // Context is a level, not a sum: the latest request that reported one wins.
        if other.context_tokens > 0 {
            self.context_tokens = other.context_tokens;
        }
        if other.next_message_tokens > 0 {
            self.next_message_tokens = other.next_message_tokens;
        }
        if other.context_window.is_some() {
            self.context_window = other.context_window;
        }
        if other.turn_budget.is_some() {
            self.turn_budget = other.turn_budget;
        }
    }
    /// This usage as one request's: its whole prompt is the context.
    pub fn as_request(mut self) -> Self {
        self.context_tokens = self.input_tokens;
        self
    }
    /// Count the reply towards the next message's prompt. API turns resend the
    /// conversation without tool results, so they start from the turn's first
    /// prompt and add `reply`. CLI sessions keep everything, so they start from
    /// the latest prompt, which only lacks the `last_text` written after it.
    pub fn finish_turn(&mut self, reply: &str, last_text: &str) {
        let (base, added) = if self.next_message_tokens > 0 {
            (self.next_message_tokens, reply)
        } else if self.context_tokens > 0 {
            (self.context_tokens, last_text)
        } else {
            return;
        };
        self.next_message_tokens =
            base.saturating_add(Self::estimate(0, added.len()).output_tokens);
    }
    pub fn is_zero(&self) -> bool {
        self.input_tokens == 0 && self.output_tokens == 0
    }
    /// Generic fallback estimate (~4 chars/token) when a provider or CLI omits usage.
    pub fn estimate(input_chars: usize, output_chars: usize) -> Self {
        Self {
            input_tokens: if input_chars == 0 {
                0
            } else {
                (input_chars as u64).div_ceil(4)
            },
            output_tokens: if output_chars == 0 {
                0
            } else {
                (output_chars as u64).div_ceil(4)
            },
            ..Self::default()
        }
    }
    /// Parse token usage from Anthropic, OpenAI/OpenRouter, or CLI JSON usage objects.
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let base_in = obj
            .get("input_tokens")
            .or_else(|| obj.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_create = obj
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read = obj
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let input_tokens = base_in
            .saturating_add(cache_create)
            .saturating_add(cache_read);
        // OpenAI-style prompts already include their cached part in `prompt_tokens`.
        let cache_read = cache_read.max(
            obj.get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        let output_tokens = obj
            .get("output_tokens")
            .or_else(|| obj.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let usage = Self {
            input_tokens,
            output_tokens,
            cached_input_tokens: cache_read,
            ..Self::default()
        };
        (!usage.is_zero()).then_some(usage)
    }
}
#[derive(Clone, Debug)]
pub struct ProviderReply {
    pub content: Vec<Block>,
    pub stop: StopReason,
    pub usage: Option<TokenUsage>,
}
#[async_trait]
pub trait Provider: Send + Sync {
    fn context_limit(&self, configured: usize) -> usize {
        configured
    }

    async fn expanded_limit(
        &self,
        configured: usize,
        _bytes: usize,
        _cancel: &mut watch::Receiver<bool>,
    ) -> Result<usize> {
        Ok(self.context_limit(configured))
    }

    fn request_bytes(&self, request: &ProviderRequest) -> Result<usize> {
        Ok(request.system.len()
            + serde_json::to_vec(&request.messages)?.len()
            + serde_json::to_vec(&request.tools)?.len())
    }

    /// Serialize the exact wire body once. Providers that can serialize can
    /// compact, measure and send the same buffer; others return `None` and are
    /// measured through `request_bytes`.
    fn serialize_request(&self, _request: &ProviderRequest) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    async fn respond(
        &self,
        request: ProviderRequest,
        cancel: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply>;

    /// Send an already serialized request body without copying the request
    /// again. Existing providers keep implementing `respond`; the default
    /// clones only when the caller has no encoded body to reuse.
    async fn respond_encoded(
        &self,
        request: &ProviderRequest,
        encoded: Option<Vec<u8>>,
        cancel: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        let _ = encoded;
        self.respond(request.clone(), cancel, emit, activity).await
    }

    /// Release any per-turn transport resources (for example an incremental
    /// upload session) after a turn succeeds, fails or is cancelled.
    async fn finish_turn(&self) {}
}

pub struct Anthropic {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    model: String,
    key: Secret,
}
impl Anthropic {
    pub fn new(model: String, key: Secret) -> Result<Self> {
        Self::with_endpoint("https://api.anthropic.com/v1/messages", model, key)
    }
    /// Only the official API and loopback test servers are accepted. This endpoint
    /// is not configurable by project Python, tools, or desktop settings.
    pub fn with_endpoint(endpoint: &str, model: String, key: Secret) -> Result<Self> {
        let endpoint = reqwest::Url::parse(endpoint)
            .map_err(|_| Error::domain("INVALID_PARAMETER", "Invalid provider endpoint"))?;
        let official = endpoint.scheme() == "https"
            && endpoint.host_str() == Some("api.anthropic.com")
            && endpoint.port_or_known_default() == Some(443);
        let local = endpoint.scheme() == "http"
            && matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]" | "::1"));
        if (!official && !local) || !endpoint.username().is_empty() || endpoint.password().is_some()
        {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Provider endpoint must be the official HTTPS API or a loopback test server",
            ));
        }
        if model.is_empty() || model.len() > 200 || model.chars().any(char::is_control) {
            return Err(Error::domain("INVALID_PARAMETER", "Enter a model ID"));
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| {
                Error::domain(
                    "LLM_UNAVAILABLE",
                    "Could not initialize the provider connection",
                )
            })?;
        Ok(Self {
            client,
            endpoint,
            model,
            key,
        })
    }
    pub fn body(&self, request: &ProviderRequest) -> Value {
        let messages=request.messages.iter().map(|message|json!({"role":match message.role{Role::User=>"user",Role::Assistant=>"assistant"},"content":message.content.iter().map(wire_block).collect::<Vec<_>>()})).collect::<Vec<_>>();
        json!({"model":self.model,"max_tokens":request.max_tokens,"system":request.system,"messages":messages,"tools":request.tools.iter().map(|tool|json!({"name":tool.name,"description":tool.description,"input_schema":tool.input_schema})).collect::<Vec<_>>(),"stream":true})
    }
}
fn wire_block(block: &Block) -> Value {
    match block {
        Block::Text { text } => json!({"type":"text","text":text}),
        Block::Native { value } => value.clone(),
        Block::ToolUse { id, name, input } => {
            json!({"type":"tool_use","id":id,"name":name,"input":input})
        }
        Block::ToolResult {
            tool_use_id,
            result,
            is_error,
        } => {
            let mut result = result.clone();
            let image = result
                .as_object_mut()
                .and_then(|object| object.remove("image"));
            let images = result
                .as_object_mut()
                .and_then(|object| object.remove("images"));
            let mut content =
                vec![json!({"type":"text","text":serde_json::to_string(&result).unwrap()})];
            if let Some(image) = image {
                content.push(json!({"type":"image","source":{"type":"base64","media_type":image["mime_type"],"data":image["data"]}}));
            }
            if let Some(Value::Array(images)) = images {
                for image in images {
                    content.push(json!({"type":"text","text":image["label"]}));
                    content.push(json!({"type":"image","source":{"type":"base64","media_type":image["mime_type"],"data":image["data"]}}));
                }
            }
            json!({"type":"tool_result","tool_use_id":tool_use_id,"content":content,"is_error":is_error})
        }
    }
}
#[async_trait]
impl Provider for Anthropic {
    fn request_bytes(&self, request: &ProviderRequest) -> Result<usize> {
        Ok(serde_json::to_vec(&self.body(request))?.len())
    }

    fn serialize_request(&self, request: &ProviderRequest) -> Result<Option<Vec<u8>>> {
        Ok(Some(serde_json::to_vec(&self.body(request))?))
    }

    async fn respond(
        &self,
        request: ProviderRequest,
        mut cancel: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Agent stopped"));
        }
        let mut key = reqwest::header::HeaderValue::from_str(self.key.expose()).map_err(|_| {
            Error::domain(
                "INVALID_PARAMETER",
                "API key contains invalid header characters",
            )
        })?;
        key.set_sensitive(true);
        let response = tokio::select! {
            response=self.client.post(self.endpoint.clone()).header("x-api-key",key).header("anthropic-version","2023-06-01").json(&self.body(&request)).send()=>response.map_err(|_|Error::domain("LLM_UNAVAILABLE","Provider connection failed or timed out"))?,
            _=cancel.changed()=>return Err(Error::domain("CANCELLED","Agent stopped")),
        };
        if !response.status().is_success() {
            let status = response.status().as_u16();
            return Err(Error::domain(
                if matches!(status, 401 | 403) {
                    "LLM_AUTHENTICATION_FAILED"
                } else if status == 429 {
                    "LLM_RATE_LIMITED"
                } else {
                    "LLM_UNAVAILABLE"
                },
                format!(
                    "Provider returned HTTP {status}. Check the API key, model access and account limits."
                ),
            ));
        }
        if !response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"))
        {
            return Err(Error::domain(
                "LLM_PROTOCOL_ERROR",
                "Provider did not return an event stream",
            ));
        }
        let mut stream = response.bytes_stream();
        let mut decoder = EventDecoder::default();
        let mut message = MessageAccumulator::default();
        let mut total = 0;
        loop {
            let next = tokio::select! {next=stream.next()=>next,_=cancel.changed()=>return Err(Error::domain("CANCELLED","Agent stopped"))};
            let Some(chunk) = next else {
                break;
            };
            let chunk = chunk
                .map_err(|_| Error::domain("LLM_UNAVAILABLE", "Provider stream was interrupted"))?;
            total += chunk.len();
            if total > 2 * 1024 * 1024 {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Provider response exceeded 2 MiB",
                ));
            }
            for event in decoder.push(&chunk)? {
                message.event(event, &emit, &activity)?;
            }
            if message.stopped {
                return message.finish();
            }
        }
        Err(Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Provider stream ended without message_stop; no partial tool calls were executed",
        ))
    }
}
/// SSE framing is independent of TCP chunks, CRLF, and UTF-8 code-point splits.
#[derive(Default)]
pub struct EventDecoder {
    done: bool,
    buffer: Vec<u8>,
}
impl EventDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>> {
        self.buffer.extend_from_slice(bytes);
        let mut events = vec![];
        loop {
            let boundary = [
                self.buffer
                    .windows(2)
                    .position(|bytes| bytes == b"\n\n")
                    .map(|index| (index, 2)),
                self.buffer
                    .windows(4)
                    .position(|bytes| bytes == b"\r\n\r\n")
                    .map(|index| (index, 4)),
            ]
            .into_iter()
            .flatten()
            .min_by_key(|(index, _)| *index);
            let Some((index, separator)) = boundary else {
                break;
            };
            if index > 512 * 1024 {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Provider event exceeded 512 KiB",
                ));
            }
            let frame = std::str::from_utf8(&self.buffer[..index]).map_err(|_| {
                Error::domain(
                    "LLM_PROTOCOL_ERROR",
                    "Provider stream contained invalid UTF-8",
                )
            })?;
            let data = frame
                .lines()
                .filter_map(|line| {
                    line.strip_prefix("data:")
                        .map(|value| value.strip_prefix(' ').unwrap_or(value))
                })
                .collect::<Vec<_>>()
                .join("\n");
            if data == "[DONE]" {
                self.done = true;
            } else if !data.is_empty() && !self.done {
                events.push(serde_json::from_str(&data).map_err(|_| {
                    Error::domain(
                        "LLM_PROTOCOL_ERROR",
                        "Provider event contained invalid JSON",
                    )
                })?);
            }
            self.buffer.drain(..index + separator);
        }
        if self.buffer.len() > 512 * 1024 {
            return Err(Error::domain(
                "AGENT_LIMIT",
                "Provider event exceeded 512 KiB",
            ));
        }
        Ok(events)
    }
}
#[derive(Default)]
struct MessageAccumulator {
    blocks: BTreeMap<u64, (Block, String, bool)>,
    stop: Option<StopReason>,
    stopped: bool,
    started: bool,
    usage: TokenUsage,
}
impl MessageAccumulator {
    fn event(&mut self, event: Value, emit: &EmitText, activity: &OutputClock) -> Result<()> {
        if self.stopped {
            return Err(protocol());
        }
        let kind = event["type"].as_str().unwrap_or("");
        if kind != "message_start" && kind != "ping" && kind != "error" && !self.started {
            return Err(protocol());
        }
        match kind {
            "message_start" => {
                if self.started {
                    return Err(protocol());
                }
                self.started = true;
                if let Some(usage) = TokenUsage::from_json(&event["message"]["usage"]) {
                    self.usage.add(usage);
                }
            }
            "ping" => {}
            "content_block_start" => {
                let index = event["index"].as_u64().ok_or_else(protocol)?;
                if index != self.blocks.len() as u64
                    || self.blocks.contains_key(&index)
                    || self.blocks.len() >= 32
                {
                    return Err(protocol());
                }
                let block = &event["content_block"];
                let content = match block["type"].as_str() {
                    Some("text") => Block::Text {
                        text: block["text"].as_str().unwrap_or("").into(),
                    },
                    Some("tool_use") => Block::ToolUse {
                        id: block["id"].as_str().ok_or_else(protocol)?.into(),
                        name: block["name"].as_str().ok_or_else(protocol)?.into(),
                        input: block["input"].clone(),
                    },
                    Some("thinking" | "redacted_thinking") => Block::Native {
                        value: block.clone(),
                    },
                    _ => {
                        return Err(Error::domain(
                            "LLM_PROTOCOL_ERROR",
                            "Provider returned an unsupported content block",
                        ));
                    }
                };
                if let Block::Text { text } = &content
                    && !text.is_empty()
                {
                    activity.touch();
                    emit(text.clone());
                }
                self.blocks.insert(index, (content, String::new(), false));
            }
            "content_block_delta" => {
                let index = event["index"].as_u64().ok_or_else(protocol)?;
                let (block, json, closed) = self.blocks.get_mut(&index).ok_or_else(protocol)?;
                if *closed {
                    return Err(protocol());
                }
                match (block, event["delta"]["type"].as_str()) {
                    (Block::Text { text }, Some("text_delta")) => {
                        let delta = event["delta"]["text"].as_str().ok_or_else(protocol)?;
                        if text.len() + delta.len() > 65536 {
                            return Err(Error::domain(
                                "AGENT_LIMIT",
                                "Assistant text exceeded 64 KiB",
                            ));
                        }
                        text.push_str(delta);
                        if !delta.is_empty() {
                            activity.touch();
                        }
                        emit(delta.into());
                    }
                    (Block::ToolUse { .. }, Some("input_json_delta")) => {
                        let partial = event["delta"]["partial_json"]
                            .as_str()
                            .ok_or_else(protocol)?;
                        if !partial.is_empty() {
                            activity.touch();
                        }
                        json.push_str(partial);
                        if json.len() > 1024 * 1024 {
                            return Err(Error::domain("AGENT_LIMIT", "Tool input exceeded 1 MiB"));
                        }
                    }
                    (
                        Block::Native { value },
                        Some(kind @ ("thinking_delta" | "signature_delta")),
                    ) => {
                        let field = if kind == "thinking_delta" {
                            "thinking"
                        } else {
                            "signature"
                        };
                        let delta = event["delta"][field].as_str().ok_or_else(protocol)?;
                        if kind == "thinking_delta" && !delta.is_empty() {
                            activity.touch();
                        }
                        let mut text = value[field].as_str().unwrap_or("").to_string();
                        if text.len() + delta.len() > 512 * 1024 {
                            return Err(Error::domain(
                                "AGENT_LIMIT",
                                "Provider native reasoning block exceeded its size limit",
                            ));
                        }
                        text.push_str(delta);
                        value[field] = json!(text);
                    }
                    _ => return Err(protocol()),
                }
            }
            "content_block_stop" => {
                let index = event["index"].as_u64().ok_or_else(protocol)?;
                let (block, json, closed) = self.blocks.get_mut(&index).ok_or_else(protocol)?;
                if *closed {
                    return Err(protocol());
                }
                if let Block::ToolUse { input, .. } = block {
                    if !json.is_empty() {
                        *input = serde_json::from_str(json).map_err(|_| protocol())?;
                    }
                    if !input.is_object() {
                        return Err(protocol());
                    }
                }
                *closed = true;
            }
            "message_delta" => {
                if let Some(usage) = TokenUsage::from_json(&event["usage"]) {
                    if usage.input_tokens > 0 {
                        self.usage.input_tokens = usage.input_tokens;
                    }
                    if usage.output_tokens > 0 {
                        self.usage.output_tokens = usage.output_tokens;
                    }
                    if usage.cached_input_tokens > 0 {
                        self.usage.cached_input_tokens = usage.cached_input_tokens;
                    }
                }
                if let Some(stop) = event["delta"]["stop_reason"].as_str() {
                    self.stop = Some(match stop {
                        "end_turn" | "stop_sequence" => StopReason::EndTurn,
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" => StopReason::MaxTokens,
                        "refusal" => StopReason::Refusal,
                        _ => return Err(protocol()),
                    });
                }
            }
            "message_stop" => self.stopped = true,
            "error" => {
                let kind = event["error"]["type"].as_str().unwrap_or("provider_error");
                let kind = if kind.len() < 80
                    && kind
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    kind
                } else {
                    "provider_error"
                };
                return Err(Error::domain(
                    "LLM_UNAVAILABLE",
                    format!("Provider stream failed ({kind}); no partial tool calls were executed"),
                ));
            }
            _ => {} // Forward-compatible ping/metadata events carry no executable tool data.
        }
        Ok(())
    }
    fn finish(self) -> Result<ProviderReply> {
        if !self.stopped || self.blocks.values().any(|(_, _, closed)| !*closed) {
            return Err(protocol());
        }
        let stop = self.stop.ok_or_else(protocol)?;
        let content = self
            .blocks
            .into_values()
            .map(|(block, _, _)| block)
            .collect::<Vec<_>>();
        let tools = content
            .iter()
            .filter(|block| matches!(block, Block::ToolUse { .. }))
            .count();
        if matches!(stop, StopReason::ToolUse) != (tools > 0) {
            return Err(protocol());
        }
        let usage = (!self.usage.is_zero()).then_some(self.usage);
        Ok(ProviderReply {
            content,
            stop,
            usage,
        })
    }
}
fn protocol() -> Error {
    Error::domain(
        "LLM_PROTOCOL_ERROR",
        "Provider sent an incomplete or inconsistent message",
    )
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn multiple_views_are_labeled_image_blocks_without_base64_in_text() {
        let block = wire_block(&Block::ToolResult {
            tool_use_id: "capture".into(),
            result: json!({"capture_id":"baseline","images":[
                {"label":"front before","mime_type":"image/png","data":"before-png"},
                {"label":"front after","mime_type":"image/png","data":"after-png"}
            ]}),
            is_error: false,
        });
        let content = block["content"].as_array().unwrap();
        assert_eq!(content.len(), 5);
        assert_eq!(
            serde_json::from_str::<Value>(content[0]["text"].as_str().unwrap()).unwrap(),
            json!({"capture_id":"baseline"})
        );
        assert_eq!(content[1]["text"], "front before");
        assert_eq!(content[2]["source"]["data"], "before-png");
        assert_eq!(content[3]["text"], "front after");
        assert_eq!(content[4]["source"]["data"], "after-png");
    }
}
