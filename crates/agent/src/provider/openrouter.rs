use super::{
    Block, EmitText, EventDecoder, Message, OutputClock, Provider, ProviderReply, ProviderRequest,
    RequestHint, Role, StopReason, TokenUsage, incremental,
};
use crate::credentials::Secret;
use async_trait::async_trait;
use cadpad_core::{Error, Result};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::watch;

const MAX_TOOL_CALLS: usize = 32;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_REASONING_BYTES: usize = 512 * 1024;
const MAX_TOOL_INPUT_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Output cap Cadpad Cloud accepts per request (cadpad-backend `internal/api/llm.go`).
const MANAGED_MAX_TOKENS: u32 = 32768;

pub struct OpenRouter {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    base_url: String,
    model: String,
    key: Secret,
    managed: bool,
    incremental: tokio::sync::Mutex<incremental::IncrementalState>,
}

impl OpenRouter {
    pub fn new(model: String, key: Secret) -> Result<Self> {
        Self::with_endpoint("https://openrouter.ai/api/v1/chat/completions", model, key)
    }

    /// Only the official API and loopback test servers are accepted. This endpoint
    /// is not configurable by project Python, tools, or desktop settings.
    pub fn with_endpoint(endpoint: &str, model: String, key: Secret) -> Result<Self> {
        Self::connect(endpoint, model, key, false)
    }

    pub(crate) fn managed(key: Secret) -> Result<Self> {
        Self::connect(
            &crate::cloud::assistant_endpoint(),
            "cadpad-cloud".into(),
            key,
            true,
        )
    }

    fn connect(endpoint: &str, model: String, key: Secret, managed: bool) -> Result<Self> {
        let endpoint = reqwest::Url::parse(endpoint)
            .map_err(|_| Error::domain("INVALID_PARAMETER", "Invalid provider endpoint"))?;
        let official = endpoint.scheme() == "https"
            && endpoint.host_str() == Some("openrouter.ai")
            && endpoint.port_or_known_default() == Some(443);
        let local = endpoint.scheme() == "http"
            && matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]" | "::1"));
        let trusted = official || local || (managed && endpoint.scheme() == "https");
        if !trusted || !endpoint.username().is_empty() || endpoint.password().is_some() {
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
        let base_url = endpoint
            .as_str()
            .strip_suffix("/v1/chat/completions")
            .unwrap_or(endpoint.as_str())
            .trim_end_matches('/')
            .to_string();
        Ok(Self {
            client,
            endpoint,
            base_url,
            model,
            key,
            managed,
            incremental: tokio::sync::Mutex::new(incremental::IncrementalState::default()),
        })
    }

    pub fn body(&self, request: &ProviderRequest) -> Value {
        let mut messages = Vec::with_capacity(request.messages.len() + 1);
        // Cadpad Cloud writes its own system prompt.
        if !self.managed {
            messages.push(json!({"role": "system", "content": request.system}));
        }
        for message in &request.messages {
            messages.extend(wire_message(message));
        }
        // Cadpad Cloud rejects requests above its own output cap.
        let max_tokens = if self.managed {
            request.max_tokens.min(MANAGED_MAX_TOKENS)
        } else {
            request.max_tokens
        };
        let mut body = json!({
            "max_tokens": max_tokens,
            "messages": messages,
            "stream": true,
            // Modeling needs tool calling; do not route to an endpoint that drops it.
            "provider": {"require_parameters": true},
        });
        if !self.managed {
            body["model"] = json!(self.model);
            body["stream_options"] = json!({"include_usage":true});
        }
        if !request.tools.is_empty() {
            body["tools"] = json!(
                request
                    .tools
                    .iter()
                    .map(|tool| json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.input_schema,
                        }
                    }))
                    .collect::<Vec<_>>()
            );
        }
        body
    }
}

fn wire_message(message: &Message) -> Vec<Value> {
    match message.role {
        Role::Assistant => vec![assistant_message(message)],
        Role::User => user_messages(message),
    }
}

fn assistant_message(message: &Message) -> Value {
    let mut text = Vec::new();
    let mut tool_calls = Vec::new();
    let mut reasoning = Vec::new();
    for block in &message.content {
        match block {
            Block::Text { text: value } => text.push(value.as_str()),
            Block::ToolUse { id, name, input } => {
                let arguments = serde_json::to_string(input).unwrap_or_else(|_| "{}".into());
                tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }));
            }
            Block::Native { value } => {
                if value["type"] == "openrouter_reasoning_details"
                    && let Some(details) = value["details"].as_array()
                {
                    reasoning.extend(details.iter().cloned());
                }
            }
            Block::ToolResult { .. } => {}
        }
    }
    let content = if text.is_empty() && !tool_calls.is_empty() {
        Value::Null
    } else {
        Value::String(text.join("\n\n"))
    };
    let mut message = json!({"role": "assistant", "content": content});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    if !reasoning.is_empty() {
        message["reasoning_details"] = json!(reasoning);
    }
    message
}

fn user_messages(message: &Message) -> Vec<Value> {
    let mut tool_results = Vec::new();
    let mut text = Vec::new();
    let mut images = Vec::new();
    for block in &message.content {
        match block {
            Block::Text { text: value } => text.push(value.as_str()),
            Block::Native { value } => {
                if let Some(image) = native_image(value) {
                    images.push((None, image));
                }
            }
            Block::ToolResult {
                tool_use_id,
                result,
                is_error,
            } => {
                let (content, embedded) = tool_result_wire(result, *is_error);
                tool_results.push(json!({
                    "role": "tool",
                    "tool_call_id": tool_use_id,
                    "content": content,
                }));
                images.extend(embedded.into_iter().map(|(label, url)| (Some(label), url)));
            }
            Block::ToolUse { .. } => {}
        }
    }
    let mut messages = tool_results;
    if !text.is_empty() || !images.is_empty() {
        messages.push(json!({
            "role": "user",
            "content": content_parts(text.join("\n\n"), &images),
        }));
    }
    messages
}

fn content_parts(text: String, images: &[(Option<String>, String)]) -> Value {
    if images.is_empty() {
        return Value::String(text);
    }
    let mut parts = Vec::with_capacity(images.len() * 2 + 1);
    if !text.is_empty() {
        parts.push(json!({"type": "text", "text": text}));
    }
    for (label, url) in images {
        if let Some(label) = label.as_deref().filter(|label| !label.is_empty()) {
            parts.push(json!({"type": "text", "text": label}));
        }
        parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
    }
    Value::Array(parts)
}

fn native_image(value: &Value) -> Option<String> {
    if value["type"] != "image" {
        return None;
    }
    let source = &value["source"];
    if source["type"] != "base64" {
        return None;
    }
    let mime = source["media_type"].as_str()?;
    let data = source["data"].as_str()?;
    if !mime.starts_with("image/") || data.is_empty() {
        return None;
    }
    Some(format!("data:{mime};base64,{data}"))
}

fn tool_image(value: &Value) -> Option<(String, String)> {
    let mime = value["mime_type"].as_str()?;
    let data = value["data"].as_str()?;
    if !mime.starts_with("image/") || data.is_empty() {
        return None;
    }
    let label = value["label"].as_str().unwrap_or("").to_string();
    Some((label, format!("data:{mime};base64,{data}")))
}

fn tool_result_wire(result: &Value, is_error: bool) -> (String, Vec<(String, String)>) {
    let mut result = result.clone();
    let mut images = Vec::new();
    if let Some(object) = result.as_object_mut() {
        if let Some(image) = object.get("image").cloned()
            && let Some((label, url)) = tool_image(&image)
        {
            object.remove("image");
            images.push((label, url));
        }
        if let Some(Value::Array(values)) = object.get("images").cloned() {
            let parsed = values.iter().map(tool_image).collect::<Option<Vec<_>>>();
            if let Some(parsed) = parsed {
                object.remove("images");
                images.extend(parsed);
            }
        }
    }
    let content = serde_json::to_string(&result).unwrap_or_else(|_| "null".into());
    if is_error {
        (format!("Tool error: {content}"), images)
    } else {
        (content, images)
    }
}

#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct MessageAccumulator {
    text: String,
    refusal: String,
    reasoning: Vec<Value>,
    reasoning_bytes: usize,
    tool_calls: BTreeMap<u64, ToolCall>,
    finish: Option<StopReason>,
    finished: bool,
    usage: TokenUsage,
}

impl MessageAccumulator {
    fn event(&mut self, event: Value, emit: &EmitText, activity: &OutputClock) -> Result<()> {
        if let Some(usage) = event.get("usage").and_then(TokenUsage::from_json) {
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
        if event.get("error").is_some() {
            let kind = event["error"]["type"]
                .as_str()
                .or_else(|| event["error"]["code"].as_str())
                .unwrap_or("provider_error");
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
        let Some(choices) = event.get("choices").and_then(Value::as_array) else {
            return Ok(());
        };
        // Empty choices carry usage or keep-alive metadata only.
        if choices.is_empty() {
            return Ok(());
        }
        if choices.len() != 1 {
            return Err(protocol("expected one response choice"));
        }
        let choice = &choices[0];
        let delta = &choice["delta"];
        // Some usage trailers carry a placeholder choice instead of choices: [].
        // Never append another token or tool fragment after a terminal choice.
        if self.finished {
            let empty = delta.is_null()
                || delta.as_object().is_some_and(|fields| {
                    fields.iter().all(|(key, value)| {
                        value.is_null()
                            || value.as_str() == Some("")
                            || value.as_array().is_some_and(Vec::is_empty)
                            || (key == "role" && value == "assistant")
                    })
                });
            if !empty || !choice["message"].is_null() || !choice["text"].is_null() {
                return Err(protocol(
                    "received additional content after the reply ended",
                ));
            }
        }
        if let Some(text) = delta["content"].as_str()
            && !text.is_empty()
        {
            if self.text.len() + text.len() > MAX_TEXT_BYTES {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Assistant text exceeded 64 KiB",
                ));
            }
            self.text.push_str(text);
            activity.touch();
            emit(text.into());
        }
        if let Some(refusal) = delta["refusal"].as_str()
            && !refusal.is_empty()
        {
            if self.refusal.len() + refusal.len() > MAX_TEXT_BYTES {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Assistant refusal exceeded 64 KiB",
                ));
            }
            self.refusal.push_str(refusal);
        }
        if let Some(reasoning) = delta["reasoning"].as_str()
            && !reasoning.is_empty()
        {
            if self.reasoning_bytes + reasoning.len() > MAX_REASONING_BYTES {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Provider native reasoning block exceeded its size limit",
                ));
            }
            self.reasoning_bytes += reasoning.len();
            activity.touch();
        }
        if let Some(details) = delta["reasoning_details"].as_array() {
            for detail in details {
                let size = serde_json::to_vec(detail)
                    .map(|bytes| bytes.len())
                    .unwrap_or(MAX_REASONING_BYTES + 1);
                if self.reasoning_bytes + size > MAX_REASONING_BYTES {
                    return Err(Error::domain(
                        "AGENT_LIMIT",
                        "Provider native reasoning block exceeded its size limit",
                    ));
                }
                self.reasoning_bytes += size;
                self.reasoning.push(detail.clone());
                activity.touch();
            }
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            if calls.len() > MAX_TOOL_CALLS {
                return Err(protocol("too many tool calls"));
            }
            if !calls.is_empty() {
                activity.touch();
            }
            for call in calls {
                let index = call["index"]
                    .as_u64()
                    .ok_or_else(|| protocol("missing tool call index"))?;
                if index >= MAX_TOOL_CALLS as u64 {
                    return Err(protocol("invalid tool call index"));
                }
                let slot = self.tool_calls.entry(index).or_default();
                if let Some(id) = call["id"].as_str()
                    && !id.is_empty()
                {
                    if id.len() > 128 || id.chars().any(char::is_control) {
                        return Err(protocol("invalid tool call ID"));
                    }
                    if !slot.id.is_empty() && slot.id != id {
                        return Err(protocol("tool call ID changed during streaming"));
                    }
                    slot.id = id.into();
                }
                if let Some(kind) = call["type"].as_str()
                    && kind != "function"
                {
                    return Err(protocol("unsupported tool type"));
                }
                if let Some(name) = call["function"]["name"].as_str()
                    && !name.is_empty()
                {
                    if name.len() > 128 || name.chars().any(char::is_control) {
                        return Err(protocol("invalid tool name"));
                    }
                    if slot.name.is_empty() {
                        slot.name = name.into();
                    } else if slot.name != name {
                        slot.name.push_str(name);
                        if slot.name.len() > 128 {
                            return Err(protocol("tool name exceeded the size limit"));
                        }
                    }
                }
                if let Some(arguments) = call["function"]["arguments"].as_str() {
                    slot.arguments.push_str(arguments);
                    if slot.arguments.len() > MAX_TOOL_INPUT_BYTES {
                        return Err(Error::domain("AGENT_LIMIT", "Tool input exceeded 1 MiB"));
                    }
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason")
            && !reason.is_null()
        {
            let mut stop = match reason.as_str() {
                Some("stop") => StopReason::EndTurn,
                Some("tool_calls" | "function_call") => StopReason::ToolUse,
                Some("length") => StopReason::MaxTokens,
                Some("content_filter") => StopReason::Refusal,
                _ => return Err(protocol("unknown finish reason")),
            };
            // Some upstreams report a plain stop after emitting tool calls.
            if matches!(stop, StopReason::EndTurn) && !self.tool_calls.is_empty() {
                stop = StopReason::ToolUse;
            }
            if matches!(stop, StopReason::EndTurn) && !self.refusal.is_empty() {
                stop = StopReason::Refusal;
            }
            if let Some(previous) = &self.finish {
                if std::mem::discriminant(previous) != std::mem::discriminant(&stop) {
                    return Err(protocol("received conflicting finish reasons"));
                }
                return Ok(());
            }
            self.finish = Some(stop);
            self.finished = true;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<ProviderReply> {
        let stop = self
            .finish
            .ok_or_else(|| protocol("missing finish reason"))?;
        let mut content = Vec::new();
        if !self.reasoning.is_empty() {
            content.push(Block::Native {
                value: json!({
                    "type": "openrouter_reasoning_details",
                    "details": self.reasoning,
                }),
            });
        }
        if !self.text.is_empty() {
            content.push(Block::Text { text: self.text });
        } else if !self.refusal.is_empty() {
            content.push(Block::Text { text: self.refusal });
        }
        // The runner retries length cutoffs with a smaller task. Do not parse
        // or execute any tool calls from a truncated or refused reply.
        if matches!(stop, StopReason::MaxTokens | StopReason::Refusal) {
            self.tool_calls.clear();
        }
        for (expected, (index, call)) in self.tool_calls.into_iter().enumerate() {
            if index != expected as u64 || call.id.is_empty() || call.name.is_empty() {
                return Err(protocol("missing tool call ID, name or index"));
            }
            let input = if call.arguments.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&call.arguments)
                    .map_err(|_| protocol("incomplete or invalid tool arguments"))?
            };
            if !input.is_object() {
                return Err(protocol("tool arguments must be a JSON object"));
            }
            content.push(Block::ToolUse {
                id: call.id,
                name: call.name,
                input,
            });
        }
        let tools = content
            .iter()
            .filter(|block| matches!(block, Block::ToolUse { .. }))
            .count();
        if matches!(stop, StopReason::ToolUse) != (tools > 0) {
            return Err(protocol("tool calls did not match the finish reason"));
        }
        let usage = (!self.usage.is_zero()).then_some(self.usage);
        Ok(ProviderReply {
            content,
            stop,
            usage,
        })
    }
}

#[async_trait]
impl Provider for OpenRouter {
    fn context_limit(&self, configured: usize) -> usize {
        // Cadpad Cloud's ingress accepts JSON bodies up to 1 MiB.
        if self.managed {
            configured.min(1 << 20)
        } else {
            configured
        }
    }

    async fn expanded_limit(
        &self,
        configured: usize,
        bytes: usize,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<usize> {
        if self.managed
            && let Some(caps) = incremental::decide(
                &self.client,
                &self.base_url,
                self.key.expose(),
                &self.incremental,
                bytes,
                0,
                cancel,
            )
            .await?
            && (caps.image_processing || caps.json_parts)
            && caps.supported_encodings.iter().any(|e| e == "binary")
        {
            return Ok(configured.min(caps.max_assembled_bytes));
        }
        Ok(self.context_limit(configured))
    }

    fn request_bytes(&self, request: &ProviderRequest) -> Result<usize> {
        Ok(serde_json::to_vec(&self.body(request))?.len())
    }

    fn serialize_request(&self, request: &ProviderRequest) -> Result<Option<Vec<u8>>> {
        Ok(Some(serde_json::to_vec(&self.body(request))?))
    }

    async fn respond(
        &self,
        request: ProviderRequest,
        cancel: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        let encoded = self.serialize_request(&request)?;
        self.respond_encoded(&request, encoded, cancel, emit, activity)
            .await
    }

    async fn respond_encoded(
        &self,
        request: &ProviderRequest,
        encoded: Option<Vec<u8>>,
        mut cancel: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        if *cancel.borrow() {
            return Err(Error::domain("CANCELLED", "Agent stopped"));
        }
        let mut key =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", self.key.expose()))
                .map_err(|_| {
                    Error::domain(
                        "INVALID_PARAMETER",
                        "API key contains invalid header characters",
                    )
                })?;
        key.set_sensitive(true);

        if self.managed {
            let encoded_len = match &encoded {
                Some(bytes) => bytes.len(),
                None => serde_json::to_vec(&self.body(request))?.len(),
            };
            let images = request_image_count(request);
            if let Some(capabilities) = incremental::decide(
                &self.client,
                &self.base_url,
                self.key.expose(),
                &self.incremental,
                encoded_len,
                images,
                &mut cancel,
            )
            .await?
            {
                let body = self.body(request);
                if let Some(response) = incremental::send_round(
                    &self.client,
                    &self.base_url,
                    self.key.expose(),
                    &self.incremental,
                    &capabilities,
                    request,
                    &body,
                    &mut cancel,
                )
                .await?
                {
                    return self
                        .stream_reply(response, &mut cancel, emit, activity)
                        .await;
                }
            }
        }

        let mut builder = self
            .client
            .post(self.endpoint.clone())
            .header(reqwest::header::AUTHORIZATION, key);
        if self.managed {
            builder = builder.headers(RequestHint::headers(request.hint));
            for (name, raw) in [
                (
                    "X-Cadpad-Conversation-ID",
                    request.conversation_id.as_deref(),
                ),
                ("X-Cadpad-Turn-ID", request.turn_id.as_deref()),
            ] {
                if let Some(value) = raw.map(str::trim).filter(|id| !id.is_empty()) {
                    let header = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
                        Error::domain(
                            "INVALID_PARAMETER",
                            "Conversation or turn ID contains invalid header characters",
                        )
                    })?;
                    builder = builder.header(name, header);
                }
            }
        }
        let payload = match encoded {
            Some(bytes) => bytes,
            None => serde_json::to_vec(&self.body(request))?,
        };
        // Only a pre-dispatch fallback can reach this point.
        if self.managed && payload.len() > 1 << 20 {
            return Err(Error::domain(
                "LEGACY_BODY_LIMIT",
                "Compact the request for the legacy endpoint",
            ));
        }
        let response = tokio::select! {
            response=builder.header(reqwest::header::CONTENT_TYPE, "application/json").body(payload).send()=>response.map_err(|_|Error::domain("LLM_UNAVAILABLE","Provider connection failed or timed out"))?,
            _=cancel.changed()=>return Err(Error::domain("CANCELLED","Agent stopped")),
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            if self.managed && status == 422 {
                return Err(incremental::response_error(response).await);
            }
            if self.managed {
                let body = read_bounded_body(response, 16 * 1024).await;
                return Err(self.status_error(status, Some(&body)));
            }
            return Err(self.status_error(status, None));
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
        self.stream_reply(response, &mut cancel, emit, activity)
            .await
    }

    async fn finish_turn(&self) {
        if self.managed {
            incremental::release(
                &self.client,
                &self.base_url,
                self.key.expose(),
                &self.incremental,
            )
            .await;
        }
    }
}

impl OpenRouter {
    #[cfg(test)]
    fn check_response_status(&self, status: u16) -> Result<()> {
        if (200..300).contains(&status) {
            return Ok(());
        }
        Err(self.status_error(status, None))
    }

    fn status_error(&self, status: u16, body: Option<&[u8]>) -> Error {
        if status == 413 {
            return Error::domain(
                "AGENT_LIMIT",
                "The server rejected the assistant request as too large. Try fewer images or a smaller selection.",
            );
        }
        let parsed = body.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let error_code = parsed
            .as_ref()
            .and_then(|value| value.pointer("/error/code"))
            .and_then(Value::as_str);
        let server_message = parsed
            .as_ref()
            .and_then(|value| value.pointer("/error/message"))
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty());
        if self.managed {
            return match status {
                402 => Error::domain(
                    "INSUFFICIENT_CREDITS",
                    server_message.unwrap_or("Cadpad Cloud credits are exhausted"),
                ),
                401 if error_code == Some("unauthorized") => Error::domain(
                    "LLM_AUTHENTICATION_FAILED",
                    server_message.unwrap_or("Cadpad Cloud authentication failed. Sign in again."),
                ),
                401 => Error::domain(
                    "LLM_UNAVAILABLE",
                    server_message
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("Provider returned HTTP {status}. Please try again.")),
                ),
                403 => Error::domain(
                    "LLM_FORBIDDEN",
                    server_message
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("Provider returned HTTP {status}. Access denied.")),
                ),
                503 => Error::domain(
                    "LLM_UNAVAILABLE",
                    server_message.unwrap_or("Cadpad Cloud assistant is disabled on this server"),
                ),
                429 => Error::domain(
                    "LLM_RATE_LIMITED",
                    server_message.map(str::to_string).unwrap_or_else(|| {
                        format!("Provider returned HTTP {status}. Check the API key, model access and account limits.")
                    }),
                ),
                _ => Error::domain(
                    "LLM_UNAVAILABLE",
                    server_message.map(str::to_string).unwrap_or_else(|| {
                        format!("Provider returned HTTP {status}. Check the API key, model access and account limits.")
                    }),
                ),
            };
        }
        Error::domain(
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
        )
    }

    async fn stream_reply(
        &self,
        response: reqwest::Response,
        cancel: &mut watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut stream = response.bytes_stream();
        let mut decoder = EventDecoder::default();
        let mut message = MessageAccumulator::default();
        let mut total = 0;
        // Usage may arrive in a separate event after the final choice.
        // Bound the wait for providers that leave a finished connection open.
        let mut deadline = None;
        loop {
            let next = tokio::select! {
                next=stream.next()=>next,
                _=async { if let Some(at) = deadline {tokio::time::sleep_until(at).await} }, if deadline.is_some()=>break,
                _=cancel.changed()=>{
                if self.managed {
                    incremental::cancel_turn(&self.client, &self.base_url, self.key.expose(), &self.incremental).await;
                }
                return Err(Error::domain("CANCELLED","Agent stopped"));
            }};
            let Some(chunk) = next else {
                break;
            };
            let chunk = chunk
                .map_err(|_| Error::domain("LLM_UNAVAILABLE", "Provider stream was interrupted"))?;
            total += chunk.len();
            if total > MAX_RESPONSE_BYTES {
                return Err(Error::domain(
                    "AGENT_LIMIT",
                    "Provider response exceeded 2 MiB",
                ));
            }
            for event in decoder.push(&chunk)? {
                message.event(event, &emit, &activity)?;
            }
            if decoder.done {
                break;
            }
            if message.finished && deadline.is_none() {
                deadline = Some(tokio::time::Instant::now() + Duration::from_secs(2));
            }
        }
        if message.finished {
            return message.finish();
        }
        Err(Error::domain(
            "LLM_PROTOCOL_ERROR",
            "Provider stream ended without a finish reason; no partial tool calls were executed",
        ))
    }
}

pub(super) fn request_image_count(request: &ProviderRequest) -> usize {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn managed_cloud_requests_carry_conversation_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                headers.push_str(&line);
            }
            let mut payload = vec![0; length];
            reader.read_exact(&mut payload).await.unwrap();
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            headers
        });
        let provider = OpenRouter::connect(
            &format!("http://{address}/v1/chat/completions"),
            "cadpad-cloud".into(),
            Secret::new("test-secret".into()).unwrap(),
            true,
        )
        .unwrap();
        let request = ProviderRequest {
            system: "system".into(),
            messages: vec![Message::text(Role::User, "hi".into())],
            tools: vec![],
            max_tokens: 10,
            conversation_id: Some("conv-test".into()),
            turn_id: Some("turn-test".into()),
            hint: Some(RequestHint { kind: "plan_step", retry: true }),
        };
        let (_send, cancel) = tokio::sync::watch::channel(false);
        provider
            .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
            .await
            .unwrap();
        let headers = server.await.unwrap().to_lowercase();
        assert!(headers.contains("x-cadpad-conversation-id: conv-test"));
        assert!(headers.contains("x-cadpad-turn-id: turn-test"));
        assert!(headers.contains("x-cadpad-request-kind: plan_step"));
        assert!(headers.contains("x-cadpad-request-retry: true"));
    }

    #[test]
    fn only_cadpad_cloud_gets_no_system_prompt() {
        let request = ProviderRequest {
            system: "system".into(),
            messages: vec![Message::text(Role::User, "hi".into())],
            tools: vec![],
            max_tokens: 10,
            conversation_id: None,
            turn_id: None,
            hint: None,
        };
        for (managed, roles) in [(true, vec!["user"]), (false, vec!["system", "user"])] {
            let provider = OpenRouter::connect(
                "http://127.0.0.1:9/v1/chat/completions",
                "model".into(),
                Secret::new("test-secret".into()).unwrap(),
                managed,
            )
            .unwrap();
            let body = provider.body(&request);
            let sent = body["messages"].as_array().unwrap();
            assert_eq!(sent.iter().map(|m| m["role"].as_str().unwrap()).collect::<Vec<_>>(), roles);
        }
    }

    mod incremental_tests {
        use super::*;
        use base64::{Engine, engine::general_purpose::STANDARD};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        #[derive(Default)]
        struct MockState {
            requests: Vec<(String, String, String, Vec<u8>)>,
            uploaded: HashMap<String, HashMap<usize, Vec<u8>>>,
            chunk_counts: HashMap<String, usize>,
            caps_404: bool,
            json_parts: bool,
            force_413_once: bool,
            fail_next_chunk: usize,
            drop_next_chunk: bool,
            hang_chunks: bool,
        }

        async fn read_http(
            stream: &mut tokio::net::TcpStream,
        ) -> Option<(String, String, String, Vec<u8>)> {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end;
            loop {
                let n = stream.read(&mut tmp).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
                if buf.len() > 128 * 1024 {
                    return None;
                }
            }
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let mut lines = headers.lines();
            let first = lines.next()?.to_string();
            let mut parts = first.split_whitespace();
            let method = parts.next()?.to_string();
            let path = parts.next()?.to_string();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("content-length") {
                        value.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            let mut body = buf[header_end..].to_vec();
            while body.len() < length {
                let n = stream.read(&mut tmp).await.ok()?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            body.truncate(length);
            Some((method, path, headers, body))
        }

        async fn respond_http(
            stream: &mut tokio::net::TcpStream,
            status: u16,
            content_type: &str,
            body: &[u8],
        ) {
            let reason = match status {
                200 => "OK",
                201 => "Created",
                204 => "No Content",
                404 => "Not Found",
                413 => "Payload Too Large",
                _ => "Error",
            };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }

        async fn spawn_mock(state: Arc<Mutex<MockState>>) -> (String, tokio::task::JoinHandle<()>) {
            let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listen.local_addr().unwrap();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listen.accept().await else {
                        return;
                    };
                    let state = state.clone();
                    tokio::spawn(async move {
                        let Some((method, path, headers, body)) = read_http(&mut stream).await
                        else {
                            return;
                        };
                        state.lock().unwrap().requests.push((
                            method.clone(),
                            path.clone(),
                            headers.clone(),
                            body.clone(),
                        ));
                        let (status, content_type, response) =
                            handle_mock(&state, &method, &path, &headers, &body).await;
                        if status != 0 {
                            respond_http(&mut stream, status, content_type, &response).await;
                        }
                    });
                }
            });
            (format!("http://{address}"), task)
        }

        async fn handle_mock(
            state: &Arc<Mutex<MockState>>,
            method: &str,
            path: &str,
            headers: &str,
            body: &[u8],
        ) -> (u16, &'static str, Vec<u8>) {
            if method == "GET" && path == "/v1/chat/capabilities" {
                if state.lock().unwrap().caps_404 {
                    return (
                        404,
                        "application/json",
                        br#"{"error":{"code":"not_found"}}"#.to_vec(),
                    );
                }
                return (
                    200,
                    "application/json",
                    json!({
                        "version": 1,
                        "incremental": true,
                        "json_parts": state.lock().unwrap().json_parts,
                        "max_body_bytes": 1 << 20,
                        "max_chunk_bytes": 64 << 10,
                        "max_part_bytes": 16 << 20,
                        "max_assembled_bytes": 16 << 20,
                        "max_parts": 256,
                        "max_manifest_bytes": 512 << 10,
                        "ttl_seconds": 900,
                        "supported_encodings": ["binary", "base64"],
                        "image_processing": true
                    })
                    .to_string()
                    .into_bytes(),
                );
            }
            if method == "POST" && path == "/v1/chat/turns" {
                return (
                    201,
                    "application/json",
                    json!({"session_id": "sess-1", "expires_at": "2099-01-01T00:00:00Z"})
                        .to_string()
                        .into_bytes(),
                );
            }
            if method == "POST" && path.ends_with("/parts/missing") {
                let value: Value = serde_json::from_slice(body).unwrap();
                let mut missing = Vec::new();
                for check in value["parts"].as_array().unwrap() {
                    let digest = check["digest"].as_str().unwrap().to_string();
                    let size = check["size"].as_u64().unwrap() as usize;
                    let chunk_size = check["chunk_size"].as_u64().unwrap() as usize;
                    let count = size.div_ceil(chunk_size).max(1);
                    state
                        .lock()
                        .unwrap()
                        .chunk_counts
                        .insert(digest.clone(), count);
                    missing.push(json!({
                        "digest": digest,
                        "size": size,
                        "chunk_count": count,
                        "missing_chunks": (0..count).collect::<Vec<_>>(),
                        "complete": false
                    }));
                }
                return (
                    200,
                    "application/json",
                    json!({"missing": missing, "present": []})
                        .to_string()
                        .into_bytes(),
                );
            }
            if method == "POST" && path.ends_with("/parts/batch") {
                let value: Value = serde_json::from_slice(body).unwrap();
                let parts = value["parts"].as_array().unwrap().iter().map(|part| {
                    json!({"digest": part["digest"], "complete": true, "size": part["data"].as_str().map(|d| d.len()).unwrap_or(0)})
                }).collect::<Vec<_>>();
                return (
                    200,
                    "application/json",
                    json!({"parts": parts}).to_string().into_bytes(),
                );
            }
            if method == "PUT" && path.contains("/parts/") && path.contains("/chunks/") {
                let segments = path.split('/').collect::<Vec<_>>();
                let digest = segments[segments.len() - 3].to_string();
                let index: usize = segments[segments.len() - 1].parse().unwrap();
                if state.lock().unwrap().hang_chunks {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return (500, "application/json", Vec::new());
                }
                let mut guard = state.lock().unwrap();
                if guard.drop_next_chunk {
                    guard.drop_next_chunk = false;
                    return (0, "application/json", Vec::new());
                }
                if guard.fail_next_chunk > 0 {
                    guard.fail_next_chunk -= 1;
                    return (
                        503,
                        "application/json",
                        br#"{"error":{"code":"temporarily_unavailable"}}"#.to_vec(),
                    );
                }
                if guard.force_413_once {
                    guard.force_413_once = false;
                    return (
                        413,
                        "application/json",
                        br#"{"error":{"code":"request_too_large"}}"#.to_vec(),
                    );
                }
                let chunk_count = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("x-cadpad-chunk-count")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap();
                let entry = guard.uploaded.entry(digest.clone()).or_default();
                entry.insert(index, body.to_vec());
                let complete = entry.len() == chunk_count;
                let assembled = if complete {
                    let mut data = Vec::new();
                    for i in 0..chunk_count {
                        data.extend_from_slice(entry.get(&i).unwrap());
                    }
                    Some(data)
                } else {
                    None
                };
                let size = assembled.as_ref().map(|d| d.len()).unwrap_or(0);
                drop(guard);
                return (
                    200,
                    "application/json",
                    json!({"digest": digest, "size": size, "chunk_count": chunk_count, "received_chunks": index + 1, "complete": complete})
                        .to_string()
                        .into_bytes(),
                );
            }
            if method == "POST" && path.ends_with("/rounds") {
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
                return (200, "text/event-stream", sse.as_bytes().to_vec());
            }
            if method == "POST" && path.ends_with("/cancel") {
                return (200, "application/json", br#"{"cancelled":true}"#.to_vec());
            }
            if method == "DELETE" && path.starts_with("/v1/chat/turns/") {
                return (204, "application/json", Vec::new());
            }
            if method == "POST" && path == "/v1/chat/completions" {
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"legacy\"},\"finish_reason\":\"stop\"}]}\n\n";
                return (200, "text/event-stream", sse.as_bytes().to_vec());
            }
            (
                404,
                "application/json",
                br#"{"error":{"code":"not_found"}}"#.to_vec(),
            )
        }

        fn large_image_request(image_bytes: &[u8]) -> ProviderRequest {
            ProviderRequest {
                system: "system".into(),
                messages: vec![Message {
                    role: Role::User,
                    content: vec![
                        Block::Text {
                            text: "inspect this view".into(),
                        },
                        Block::Native {
                            value: json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": "image/png",
                                    "data": STANDARD.encode(image_bytes)
                                }
                            }),
                        },
                    ],
                }],
                tools: vec![],
                max_tokens: 100,
                conversation_id: Some("conv-inc".into()),
                turn_id: Some("turn-inc".into()),
                hint: None,
            }
        }

        #[tokio::test]
        #[ignore = "run via backend TestLocalTransportProbe with an isolated PostgreSQL database"]
        async fn local_transport_probe() {
            let base = std::env::var("CADPAD_TEST_TRANSPORT_URL").unwrap();
            assert!(base.starts_with("http://127.0.0.1:"));
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "test".into(),
                Secret::new(std::env::var("CADPAD_TEST_TRANSPORT_KEY").unwrap()).unwrap(),
                true,
            )
            .unwrap();
            let mut request = large_image_request(&vec![7u8; 850_000]);
            request.system = "system".repeat(512);
            request
                .messages
                .insert(0, Message::text(Role::User, "x".repeat(95_000)));
            let (_tx, mut cancel) = tokio::sync::watch::channel(false);
            let size = provider.request_bytes(&request).unwrap();
            assert!(
                size > 1 << 20
                    && size
                        < provider
                            .expanded_limit(2 << 20, size, &mut cancel)
                            .await
                            .unwrap()
            );
            for _ in 0..2 {
                provider
                    .respond(
                        request.clone(),
                        cancel.clone(),
                        Arc::new(|_| {}),
                        OutputClock::new(),
                    )
                    .await
                    .unwrap();
                request
                    .messages
                    .push(Message::text(Role::User, "continue".to_string()));
            }
            provider.finish_turn().await;
        }

        #[tokio::test]
        async fn text_parts_reuse_and_image_only_server_fallback() {
            for json_parts in [true, false] {
                let state = Arc::new(Mutex::new(MockState::default()));
                state.lock().unwrap().json_parts = json_parts;
                let (base, task) = spawn_mock(state.clone()).await;
                let provider = OpenRouter::connect(
                    &format!("{base}/v1/chat/completions"),
                    "test".into(),
                    Secret::new("test-secret".into()).unwrap(),
                    true,
                )
                .unwrap();
                let mut request = large_image_request(&[1; 8]);
                request.messages = vec![Message::text(Role::User, "x".repeat(550_000))];
                let (_send, mut cancel) = tokio::sync::watch::channel(false);
                assert_eq!(
                    provider
                        .expanded_limit(2 << 20, 1_100_000, &mut cancel)
                        .await
                        .unwrap(),
                    2 << 20
                );
                for _ in 0..2 {
                    provider
                        .respond(
                            request.clone(),
                            cancel.clone(),
                            Arc::new(|_| {}),
                            OutputClock::new(),
                        )
                        .await
                        .unwrap();
                }
                let requests = state.lock().unwrap().requests.clone();
                assert!(requests.iter().all(|(_, _, _, body)| body.len() <= 1 << 20));
                let count = |suffix: &str| {
                    requests
                        .iter()
                        .filter(|(_, path, _, _)| path.ends_with(suffix))
                        .count()
                };
                if json_parts {
                    assert_eq!(count("/parts/missing"), 1);
                    assert_eq!(count("/rounds"), 2);
                    assert_eq!(count("/completions"), 0);
                    for (_, _, _, body) in requests
                        .iter()
                        .filter(|(_, path, _, _)| path.ends_with("/rounds"))
                    {
                        let manifest: Value = serde_json::from_slice(body).unwrap();
                        assert!(manifest["messages"][0]["json_part"].is_string());
                        assert!(body.len() < 1024);
                    }
                } else {
                    assert_eq!(count("/rounds"), 0);
                    assert_eq!(count("/completions"), 2);
                }
                task.abort();
            }
        }

        #[tokio::test]
        async fn incremental_upload_reuses_parts_and_session_across_rounds() {
            let state = Arc::new(Mutex::new(MockState::default()));
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "cadpad-cloud".into(),
                Secret::new("test-secret".into()).unwrap(),
                true,
            )
            .unwrap();
            let payload = vec![7u8; 80_000];
            let mut request = large_image_request(&payload);
            request.hint = Some(RequestHint { kind: "plan", retry: false });
            let (_send, cancel) = tokio::sync::watch::channel(false);
            let reply = provider
                .respond(
                    request.clone(),
                    cancel.clone(),
                    Arc::new(|_| {}),
                    OutputClock::new(),
                )
                .await
                .unwrap();
            assert!(matches!(reply.stop, StopReason::EndTurn));
            // Second round reuses the session, skips the missing probe and upload.
            let mut second = request.clone();
            second.messages[0].content.push(Block::Text {
                text: "second round".into(),
            });
            let reply = provider
                .respond(second, cancel.clone(), Arc::new(|_| {}), OutputClock::new())
                .await
                .unwrap();
            assert!(matches!(reply.stop, StopReason::EndTurn));
            provider.finish_turn().await;

            let requests = state.lock().unwrap().requests.clone();
            let created = requests
                .iter()
                .find(|(method, path, ..)| method == "POST" && path == "/v1/chat/turns")
                .unwrap();
            let headers = created.2.to_lowercase();
            assert!(headers.contains("x-cadpad-request-kind: plan"));
            assert!(!headers.contains("x-cadpad-request-retry"));
            let count = |method: &str, path_check: &dyn Fn(&str) -> bool| {
                requests
                    .iter()
                    .filter(|(m, p, _, _)| m == method && path_check(p))
                    .count()
            };
            assert_eq!(
                count("GET", &|p| p == "/v1/chat/capabilities"),
                1,
                "capabilities should be cached"
            );
            assert_eq!(
                count("POST", &|p| p == "/v1/chat/turns"),
                1,
                "turn session should be reused"
            );
            assert_eq!(
                count("POST", &|p| p.ends_with("/parts/missing")),
                1,
                "uploaded part should not be probed again"
            );
            assert_eq!(
                count("PUT", &|p| p.contains("/chunks/")),
                2,
                "80 KiB at 64 KiB chunk size uploads two chunks once"
            );
            assert_eq!(
                count("POST", &|p| p.ends_with("/rounds")),
                2,
                "both rounds submitted"
            );
            assert_eq!(
                count("DELETE", &|p| p == "/v1/chat/turns/sess-1"),
                1,
                "session released"
            );
            assert_eq!(
                state.lock().unwrap().uploaded.len(),
                1,
                "binary part uploaded once"
            );
            let round_bodies = requests
                .iter()
                .filter(|(_, p, _, _)| p.ends_with("/rounds"))
                .map(|(_, _, _, body)| serde_json::from_slice::<Value>(body).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(round_bodies[0]["sequence"], 1);
            assert_eq!(round_bodies[1]["sequence"], 2);
            assert_ne!(
                round_bodies[0]["idempotency_key"],
                round_bodies[1]["idempotency_key"]
            );
            let manifest_text = round_bodies[0].to_string();
            assert!(manifest_text.contains("cadpad-part://"));
            assert!(!manifest_text.contains("data:image"));
            // The committed binary body equals the original image bytes.
            let uploaded = state
                .lock()
                .unwrap()
                .uploaded
                .values()
                .next()
                .unwrap()
                .clone();
            let mut assembled = Vec::new();
            for index in 0..2 {
                assembled.extend_from_slice(uploaded.get(&index).unwrap());
            }
            assert_eq!(assembled, payload);
            task.abort();
        }

        #[tokio::test]
        async fn small_text_and_old_servers_stay_on_legacy_post() {
            let state = Arc::new(Mutex::new(MockState::default()));
            state.lock().unwrap().caps_404 = true;
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "cadpad-cloud".into(),
                Secret::new("test-secret".into()).unwrap(),
                true,
            )
            .unwrap();
            let request = ProviderRequest {
                system: "system".into(),
                messages: vec![Message::text(Role::User, "hi".into())],
                tools: vec![],
                max_tokens: 100,
                conversation_id: Some("conv".into()),
                turn_id: Some("turn".into()),
                hint: None,
            };
            let (_send, cancel) = tokio::sync::watch::channel(false);
            provider
                .respond(
                    request.clone(),
                    cancel.clone(),
                    Arc::new(|_| {}),
                    OutputClock::new(),
                )
                .await
                .unwrap();
            let requests = state.lock().unwrap().requests.clone();
            assert_eq!(requests.len(), 1, "small text must not probe capabilities");
            assert_eq!(requests[0].1, "/v1/chat/completions");
            // A large request probes capabilities, gets 404, and falls back to legacy POST.
            state.lock().unwrap().requests.clear();
            let request = large_image_request(&[1u8; 80_000]);
            provider
                .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
                .await
                .unwrap();
            let requests = state.lock().unwrap().requests.clone();
            let paths = requests
                .iter()
                .map(|(_, p, _, _)| p.as_str())
                .collect::<Vec<_>>();
            assert!(paths.contains(&"/v1/chat/capabilities"));
            assert!(paths.contains(&"/v1/chat/completions"));
            assert!(!paths.iter().any(|p| p.contains("/turns")));
            task.abort();
        }

        #[tokio::test]
        async fn upload_413_shrinks_chunk_size_within_budget() {
            let state = Arc::new(Mutex::new(MockState::default()));
            state.lock().unwrap().force_413_once = true;
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "cadpad-cloud".into(),
                Secret::new("test-secret".into()).unwrap(),
                true,
            )
            .unwrap();
            // 70 KiB > batch limit so it uses chunk upload; first PUT gets 413.
            let request = large_image_request(&[3u8; 70_000]);
            let (_send, cancel) = tokio::sync::watch::channel(false);
            provider
                .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
                .await
                .unwrap();
            let requests = state.lock().unwrap().requests.clone();
            let puts = requests
                .iter()
                .filter(|(m, p, _, _)| m == "PUT" && p.contains("/chunks/"))
                .collect::<Vec<_>>();
            assert!(
                puts.len() > 2,
                "shrunk chunking should send more chunks after 413"
            );
            let last_headers = puts.last().unwrap().2.to_lowercase();
            assert!(
                last_headers.contains("x-cadpad-chunk-size: 32768"),
                "chunk size should halve from 64 KiB: {last_headers}"
            );
            task.abort();
        }

        #[tokio::test]
        async fn upload_retries_transient_503_with_backoff() {
            let state = Arc::new(Mutex::new(MockState::default()));
            state.lock().unwrap().fail_next_chunk = 1;
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "cadpad-cloud".into(),
                Secret::new("test-secret".into()).unwrap(),
                true,
            )
            .unwrap();
            let request = large_image_request(&[5u8; 70_000]);
            let (_send, cancel) = tokio::sync::watch::channel(false);
            let reply = provider
                .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
                .await
                .unwrap();
            assert!(matches!(reply.stop, StopReason::EndTurn));
            let requests = state.lock().unwrap().requests.clone();
            let put_attempts = requests
                .iter()
                .filter(|(m, p, _, _)| m == "PUT" && p.contains("/chunks/"))
                .count();
            assert!(
                put_attempts >= 3,
                "expected one failed attempt plus two chunks, got {put_attempts}"
            );
            task.abort();
        }

        #[tokio::test]
        async fn upload_retries_dropped_connection() {
            let state = Arc::new(Mutex::new(MockState::default()));
            state.lock().unwrap().drop_next_chunk = true;
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = OpenRouter::connect(
                &format!("{base}/v1/chat/completions"),
                "cadpad-cloud".into(),
                Secret::new("test-secret".into()).unwrap(),
                true,
            )
            .unwrap();
            let request = large_image_request(&[6u8; 70_000]);
            let (_send, cancel) = tokio::sync::watch::channel(false);
            provider
                .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
                .await
                .unwrap();
            let requests = state.lock().unwrap().requests.clone();
            let put_attempts = requests
                .iter()
                .filter(|(m, p, _, _)| m == "PUT" && p.contains("/chunks/"))
                .count();
            assert!(
                put_attempts >= 3,
                "dropped connection should be retried, attempts={put_attempts}"
            );
            task.abort();
        }

        #[tokio::test]
        async fn cancel_stops_upload_and_requests_remote_cancel() {
            let state = Arc::new(Mutex::new(MockState::default()));
            state.lock().unwrap().hang_chunks = true;
            let (base, task) = spawn_mock(state.clone()).await;
            let provider = Arc::new(
                OpenRouter::connect(
                    &format!("{base}/v1/chat/completions"),
                    "cadpad-cloud".into(),
                    Secret::new("test-secret".into()).unwrap(),
                    true,
                )
                .unwrap(),
            );
            let request = large_image_request(&[9u8; 70_000]);
            let (send, cancel) = tokio::sync::watch::channel(false);
            let task_provider = provider.clone();
            let running = tokio::spawn(async move {
                task_provider
                    .respond(request, cancel, Arc::new(|_| {}), OutputClock::new())
                    .await
            });
            let mut saw_put = false;
            for _ in 0..100 {
                if state
                    .lock()
                    .unwrap()
                    .requests
                    .iter()
                    .any(|(m, p, _, _)| m == "PUT" && p.contains("/chunks/"))
                {
                    saw_put = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(saw_put, "upload should reach the stalled chunk request");
            send.send_replace(true);
            let result = tokio::time::timeout(Duration::from_secs(3), running)
                .await
                .expect("cancelled upload should return promptly")
                .unwrap();
            assert_eq!(result.unwrap_err().code(), "CANCELLED");
            let mut saw_cancel = false;
            for _ in 0..50 {
                if state
                    .lock()
                    .unwrap()
                    .requests
                    .iter()
                    .any(|(m, p, _, _)| m == "POST" && p.ends_with("/cancel"))
                {
                    saw_cancel = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(saw_cancel, "Stop should cancel the backend turn");
            task.abort();
        }
    }

    #[test]
    fn cloud_request_limit_does_not_constrain_direct_providers() {
        let key = || Secret::new("test-secret".into()).unwrap();
        let endpoint = "http://127.0.0.1:9/v1/chat/completions";
        let managed = OpenRouter::connect(endpoint, "cadpad-cloud".into(), key(), true).unwrap();
        let direct = OpenRouter::connect(endpoint, "some/model".into(), key(), false).unwrap();
        let anthropic = crate::provider::Anthropic::new("claude-test".into(), key()).unwrap();
        assert_eq!(managed.context_limit(2 << 20), 1 << 20);
        assert_eq!(direct.context_limit(2 << 20), 2 << 20);
        assert_eq!(anthropic.context_limit(2 << 20), 2 << 20);
        // Error mapping stays provider-specific.
        assert_eq!(
            managed.check_response_status(402).unwrap_err().code(),
            "INSUFFICIENT_CREDITS"
        );
        assert_eq!(
            managed.check_response_status(503).unwrap_err().code(),
            "LLM_UNAVAILABLE"
        );
        assert_eq!(
            managed.check_response_status(413).unwrap_err().code(),
            "AGENT_LIMIT"
        );
        let error = direct.check_response_status(402).unwrap_err();
        assert_eq!(error.code(), "LLM_UNAVAILABLE");
    }

    #[test]
    fn managed_cloud_clamps_output_cap_to_backend_limit() {
        let key = || Secret::new("test-secret".into()).unwrap();
        let request = ProviderRequest {
            system: "system".into(),
            messages: vec![Message::text(Role::User, "hi".into())],
            tools: vec![],
            max_tokens: 65536,
            conversation_id: None,
            turn_id: None,
            hint: None,
        };
        let endpoint = "http://127.0.0.1:9/v1/chat/completions";
        let managed = OpenRouter::connect(endpoint, "cadpad-cloud".into(), key(), true).unwrap();
        assert_eq!(managed.body(&request)["max_tokens"], MANAGED_MAX_TOKENS);
        let direct = OpenRouter::connect(endpoint, "some/model".into(), key(), false).unwrap();
        assert_eq!(direct.body(&request)["max_tokens"], 65536);
    }
}

async fn read_bounded_body(response: reqwest::Response, limit: usize) -> Vec<u8> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(Ok(chunk)) = stream.next().await {
        let remaining = limit.saturating_sub(body.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        body.extend_from_slice(&chunk[..take]);
        if body.len() >= limit {
            break;
        }
    }
    body
}

fn protocol(reason: &str) -> Error {
    Error::domain(
        "LLM_PROTOCOL_ERROR",
        format!("Provider response error ({reason}). No tool calls from this reply were executed."),
    )
}
