//! Headless Claude / Codex / Cursor / OpenCode / Antigravity CLIs as agent hosts.
//! Cadpad supplies tools through the existing MCP bridge; the CLI owns the loop.
use crate::platform::{self, LongPrompt, ProcessTree, which};
use cadpad_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Child,
    sync::watch,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    AnthropicApi,
    #[serde(rename = "openrouter_api")]
    OpenRouterApi,
    CadpadCloud,
    ClaudeCli,
    CodexCli,
    CursorCli,
    #[serde(rename = "opencode_cli")]
    OpenCodeCli,
    #[serde(rename = "antigravity_cli")]
    AntigravityCli,
}
impl Default for Backend {
    fn default() -> Self {
        Self::AnthropicApi
    }
}
impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AnthropicApi => "anthropic_api",
            Self::OpenRouterApi => "openrouter_api",
            Self::CadpadCloud => "cadpad_cloud",
            Self::ClaudeCli => "claude_cli",
            Self::CodexCli => "codex_cli",
            Self::CursorCli => "cursor_cli",
            Self::OpenCodeCli => "opencode_cli",
            Self::AntigravityCli => "antigravity_cli",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::AnthropicApi => "Anthropic API",
            Self::OpenRouterApi => "OpenRouter API",
            Self::CadpadCloud => "Cadpad Cloud",
            Self::ClaudeCli => "Claude Code CLI",
            Self::CodexCli => "Codex CLI",
            Self::CursorCli => "Cursor CLI",
            Self::OpenCodeCli => "OpenCode CLI",
            Self::AntigravityCli => "Antigravity CLI",
        }
    }
    pub fn is_cli(self) -> bool {
        matches!(
            self,
            Self::ClaudeCli
                | Self::CodexCli
                | Self::CursorCli
                | Self::OpenCodeCli
                | Self::AntigravityCli
        )
    }
    pub(crate) fn requires_model(self) -> bool {
        matches!(self, Self::AnthropicApi | Self::OpenRouterApi)
    }
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "anthropic" | "anthropic_api" => Ok(Self::AnthropicApi),
            "openrouter" | "openrouter_api" => Ok(Self::OpenRouterApi),
            "cadpad_cloud" => Ok(Self::CadpadCloud),
            "claude_cli" | "claude" => Ok(Self::ClaudeCli),
            "codex_cli" | "codex" => Ok(Self::CodexCli),
            "cursor_cli" | "cursor" => Ok(Self::CursorCli),
            "opencode_cli" | "opencode" => Ok(Self::OpenCodeCli),
            "antigravity_cli" | "antigravity" | "agy" => Ok(Self::AntigravityCli),
            _ => Err(Error::domain(
                "INVALID_PARAMETER",
                "Choose Cadpad Cloud, Anthropic API, OpenRouter API, Claude CLI, Codex CLI, Cursor CLI, OpenCode CLI, or Antigravity CLI",
            )),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Bridge {
    pub mcp_executable: PathBuf,
    pub connection_file: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Detection {
    pub backend: Backend,
    pub installed: bool,
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub detail: String,
}

fn candidates(backend: Backend) -> &'static [&'static str] {
    match backend {
        Backend::ClaudeCli => &["claude"],
        Backend::CodexCli => &["codex"],
        Backend::CursorCli => &["cursor-agent", "agent"],
        Backend::OpenCodeCli => &["opencode"],
        Backend::AntigravityCli => &["agy", "antigravity"],
        Backend::AnthropicApi | Backend::OpenRouterApi | Backend::CadpadCloud => &[],
    }
}

async fn run_status(binary: &Path, args: &[&str]) -> Option<(bool, String)> {
    run_status_at(binary, args, None).await
}

async fn run_status_at(
    binary: &Path,
    args: &[&str],
    directory: Option<&Path>,
) -> Option<(bool, String)> {
    let mut command = platform::command(binary);
    command.args(args);
    if let Some(directory) = directory {
        command.current_dir(directory).env("PWD", directory);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(15),
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some((output.status.success(), text))
}

/// "Logged in as …" style status output; "not logged in" is a negative.
fn reports_logged_in(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("logged in") && !lower.contains("not logged in")
}

pub async fn detect(backend: Backend) -> Detection {
    let mut detection = Detection {
        backend,
        installed: false,
        authenticated: false,
        path: None,
        detail: String::new(),
    };
    if !backend.is_cli() {
        detection.installed = true;
        detection.authenticated = true;
        #[cfg(target_os = "macos")]
        let store = "the keychain";
        #[cfg(windows)]
        let store = "Windows Credential Manager";
        #[cfg(not(any(target_os = "macos", windows)))]
        let store = "your keyring";
        detection.detail = format!("Uses an {} key from {store}", backend.label());
        return detection;
    }
    let Some(binary) = binary(backend).await else {
        detection.detail = format!(
            "Install the {} to use your subscription from Cadpad",
            backend.label()
        );
        #[cfg(windows)]
        detection
            .detail
            .push_str(". Install it in Windows itself: Cadpad cannot use a copy inside WSL");
        return detection;
    };
    detection.installed = true;
    detection.path = Some(binary.display().to_string());
    match backend {
        Backend::ClaudeCli => {
            let status = run_status(&binary, &["auth", "status"]).await;
            let value = status
                .as_ref()
                .and_then(|(_, text)| serde_json::from_str::<Value>(text.trim()).ok())
                .unwrap_or(Value::Null);
            if value["loggedIn"].as_bool().unwrap_or(false) {
                detection.authenticated = true;
                let method = value["subscriptionType"]
                    .as_str()
                    .or_else(|| value["authMethod"].as_str())
                    .unwrap_or("unknown");
                detection.detail = format!("Signed in with {method}");
            } else {
                detection.detail = "Run `claude auth login` to use your Claude subscription".into();
            }
        }
        Backend::CodexCli => {
            let status = run_status(&binary, &["login", "status"]).await;
            if status.is_some_and(|(ok, text)| ok && reports_logged_in(&text)) {
                detection.authenticated = true;
                detection.detail = "Signed in".into();
            } else {
                detection.detail = "Run `codex login` to use your ChatGPT subscription".into();
            }
        }
        Backend::CursorCli => {
            let status = run_status(&binary, &["status"]).await;
            if status.is_some_and(|(ok, text)| ok && reports_logged_in(&text)) {
                detection.authenticated = true;
                detection.detail = "Signed in".into();
            } else {
                detection.detail = "Run `agent login` to use your Cursor subscription".into();
            }
        }
        Backend::OpenCodeCli => {
            let version = run_status(&binary, &["--version"]).await;
            if !version.is_some_and(|(ok, text)| ok && opencode_v2(&text)) {
                detection.detail = "Install OpenCode 2 or newer to use it from Cadpad".into();
            } else if !opencode_models(&binary).await.is_empty() {
                // OpenCode can use saved accounts, environment credentials, local
                // providers, or free models; auth-list alone is not a readiness check.
                detection.authenticated = true;
                detection.detail = "Models available through your OpenCode configuration".into();
            } else {
                detection.detail =
                    "Configure a provider with `opencode auth login`, then check `opencode models`"
                        .into();
            }
        }
        Backend::AntigravityCli => {
            let status = run_status(&binary, &["models"]).await;
            if status.is_some_and(|(ok, text)| ok && !parse_antigravity_models(&text).is_empty()) {
                detection.authenticated = true;
                detection.detail = "Models available through your Antigravity account".into();
            } else {
                detection.detail = "Run `agy` to sign in to Antigravity".into();
            }
        }
        Backend::AnthropicApi | Backend::OpenRouterApi | Backend::CadpadCloud => {}
    }
    detection
}

pub async fn detect_all() -> Vec<Detection> {
    let (claude, codex, cursor, opencode, antigravity) = tokio::join!(
        detect(Backend::ClaudeCli),
        detect(Backend::CodexCli),
        detect(Backend::CursorCli),
        detect(Backend::OpenCodeCli),
        detect(Backend::AntigravityCli)
    );
    vec![claude, codex, cursor, opencode, antigravity]
}

pub struct LaunchRequest<'a> {
    pub backend: Backend,
    pub bridge: &'a Bridge,
    pub workspace_id: &'a str,
    pub project_directory: Option<&'a std::path::Path>,
    pub prompt: &'a str,
    pub client_name: &'a str,
    /// Empty means the CLI's own default. A saved backend label is treated the same way.
    pub model: &'a str,
    /// Provider conversation to continue. Absent starts a new one.
    pub session: Option<&'a str>,
    /// Durable directory for this chat. Absent uses a temporary directory removed after the turn.
    pub work_dir: Option<&'a Path>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
}

/// Model ids are passed as a single CLI argument, so they cannot look like flags.
pub fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && !model.starts_with('-')
        && model.chars().all(|char| {
            char.is_ascii_alphanumeric()
                || matches!(
                    char,
                    '.' | '_'
                        | '-'
                        | ':'
                        | '@'
                        | '/'
                        | '+'
                        | '='
                        | '['
                        | ']'
                        | ','
                        | '#'
                        | '~'
                        | '%'
                )
        })
}

/// The id to send to a provider, or empty when the user wants that provider's default.
pub fn selected_model(model: &str) -> &str {
    let model = model.trim();
    if valid_model_id(model) { model } else { "" }
}

pub fn legacy_default_model(model: &str) -> bool {
    let model = model.trim();
    model.is_empty()
        || [
            Backend::AnthropicApi,
            Backend::OpenRouterApi,
            Backend::ClaudeCli,
            Backend::CodexCli,
            Backend::CursorCli,
            Backend::OpenCodeCli,
            Backend::AntigravityCli,
        ]
        .into_iter()
        .any(|backend| backend.label() == model)
}

pub fn parse_cursor_models(text: &str) -> Vec<ModelChoice> {
    let mut models: Vec<ModelChoice> = Vec::new();
    for line in text.lines() {
        let Some((id, label)) = line.trim().split_once(" - ") else {
            continue;
        };
        let id = id.trim();
        let label = label.trim();
        if !valid_model_id(id) || label.is_empty() || models.iter().any(|model| model.id == id) {
            continue;
        }
        models.push(ModelChoice {
            id: id.to_string(),
            label: label.to_string(),
        });
    }
    models
}

/// `agy models` emits one `id<TAB>label` row per model after a status line.
pub fn parse_antigravity_models(text: &str) -> Vec<ModelChoice> {
    let mut models: Vec<ModelChoice> = Vec::new();
    for line in text.lines() {
        let Some((id, label)) = line
            .trim()
            .split_once('\t')
            .or_else(|| line.trim().split_once("  "))
        else {
            continue;
        };
        let id = id.trim();
        let label = label.trim();
        if !valid_model_id(id) || label.is_empty() || models.iter().any(|model| model.id == id) {
            continue;
        }
        models.push(ModelChoice {
            id: id.to_string(),
            label: label.to_string(),
        });
    }
    models
}

fn opencode_v2(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        word.trim_start_matches('v')
            .split_once('.')
            .is_some_and(|(major, _)| major.parse::<u32>().is_ok_and(|major| major >= 2))
    })
}

/// `opencode models` emits one provider/model[#variant] id per line.
pub fn parse_opencode_models(text: &str) -> Vec<ModelChoice> {
    let mut models: Vec<ModelChoice> = Vec::new();
    for id in text.lines().map(str::trim) {
        if !valid_model_id(id)
            || !id
                .split_once('/')
                .is_some_and(|(provider, model)| !provider.is_empty() && !model.is_empty())
            || models.iter().any(|model| model.id == id)
        {
            continue;
        }
        models.push(ModelChoice {
            id: id.into(),
            label: id.into(),
        });
    }
    models
}

async fn opencode_models(binary: &Path) -> Vec<ModelChoice> {
    // Match the isolated launch directory while retaining the user's global
    // OpenCode configuration and authentication.
    run_status_at(
        binary,
        &["models", "--standalone"],
        Some(&std::env::temp_dir()),
    )
    .await
    .filter(|(ok, _)| *ok)
    .map(|(_, text)| parse_opencode_models(&text))
    .unwrap_or_default()
}

pub fn parse_codex_models(value: &Value) -> Vec<ModelChoice> {
    let Some(entries) = value.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries {
        if entry.get("visibility").and_then(Value::as_str) == Some("hide") {
            continue;
        }
        let Some(id) = entry
            .get("slug")
            .and_then(Value::as_str)
            .filter(|id| valid_model_id(id))
        else {
            continue;
        };
        let label = entry
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|label| !label.is_empty())
            .unwrap_or(id);
        let priority = entry
            .get("priority")
            .and_then(Value::as_i64)
            .unwrap_or(1_000);
        rows.push((
            priority,
            ModelChoice {
                id: id.to_string(),
                label: label.to_string(),
            },
        ));
    }
    rows.sort_by_key(|(priority, _)| *priority);
    rows.into_iter().map(|(_, model)| model).collect()
}

pub fn parse_anthropic_models(value: &Value) -> Vec<ModelChoice> {
    let Some(entries) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut models: Vec<ModelChoice> = Vec::new();
    for entry in entries {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| valid_model_id(id))
        else {
            continue;
        };
        if models.iter().any(|model| model.id == id) {
            continue;
        }
        let label = entry
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|label| !label.is_empty())
            .unwrap_or(id);
        models.push(ModelChoice {
            id: id.to_string(),
            label: label.to_string(),
        });
    }
    models
}

/// `GET /api/v1/models` lists OpenAI-compatible model ids. Cadpad needs tool
/// calling, so entries that advertise parameters without tools are omitted.
pub fn parse_openrouter_models(value: &Value) -> Vec<ModelChoice> {
    let Some(entries) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut models: Vec<ModelChoice> = Vec::new();
    for entry in entries {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| valid_model_id(id))
        else {
            continue;
        };
        if let Some(parameters) = entry.get("supported_parameters").and_then(Value::as_array)
            && !parameters
                .iter()
                .any(|parameter| parameter.as_str() == Some("tools"))
        {
            continue;
        }
        if models.iter().any(|model| model.id == id) {
            continue;
        }
        let label = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|label| !label.is_empty())
            .unwrap_or(id);
        models.push(ModelChoice {
            id: id.to_string(),
            label: label.chars().take(200).collect(),
        });
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    models
}

pub fn parse_claude_model_help(help: &str) -> Vec<ModelChoice> {
    let mut block = String::new();
    let mut remaining = 0u8;
    for line in help.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("--model") {
            remaining = 8;
        }
        if remaining == 0 {
            continue;
        }
        // The alias examples sit in the wrapped --model description, before the next flag.
        if !trimmed.starts_with("--model") && trimmed.starts_with('-') {
            break;
        }
        block.push_str(line);
        block.push(' ');
        remaining -= 1;
    }
    let mut models: Vec<ModelChoice> = Vec::new();
    let mut rest = block.as_str();
    while let Some(start) = rest.find('\'') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('\'') else { break };
        let id = &rest[..end];
        rest = &rest[end + 1..];
        if valid_model_id(id) && !models.iter().any(|model| model.id == id) {
            let mut label = id.to_string();
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            models.push(ModelChoice {
                id: id.to_string(),
                label: format!("{label} (latest)"),
            });
        }
    }
    models
}

fn claude_fallback() -> Vec<ModelChoice> {
    ["fable", "opus", "sonnet"]
        .into_iter()
        .map(|id| {
            let mut label = id.to_string();
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            ModelChoice {
                id: id.to_string(),
                label: format!("{label} (latest)"),
            }
        })
        .collect()
}

fn json_document(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

async fn binary(backend: Backend) -> Option<PathBuf> {
    for name in candidates(backend) {
        if let Some(path) = which(name).await {
            return Some(path);
        }
    }
    None
}

/// Models the installed CLI can run. Claude falls back to the aliases its help documents.
pub async fn list_models(backend: Backend) -> Vec<ModelChoice> {
    if !backend.is_cli() {
        return Vec::new();
    }
    let Some(binary) = binary(backend).await else {
        return if backend == Backend::ClaudeCli {
            claude_fallback()
        } else {
            Vec::new()
        };
    };
    match backend {
        Backend::ClaudeCli => {
            let help = run_status(&binary, &["--help"]).await.map(|(_, text)| text);
            let parsed = help
                .as_deref()
                .map(parse_claude_model_help)
                .unwrap_or_default();
            if parsed.is_empty() {
                claude_fallback()
            } else {
                parsed
            }
        }
        Backend::CodexCli => {
            let Some((ok, text)) = run_status(&binary, &["debug", "models"]).await else {
                return Vec::new();
            };
            if !ok {
                return Vec::new();
            }
            json_document(&text)
                .and_then(|text| serde_json::from_str(text).ok())
                .map(|value| parse_codex_models(&value))
                .unwrap_or_default()
        }
        Backend::CursorCli => run_status(&binary, &["--list-models"])
            .await
            .map(|(_, text)| parse_cursor_models(&text))
            .unwrap_or_default(),
        Backend::OpenCodeCli => opencode_models(&binary).await,
        Backend::AntigravityCli => run_status(&binary, &["models"])
            .await
            .map(|(_, text)| parse_antigravity_models(&text))
            .unwrap_or_default(),
        Backend::AnthropicApi | Backend::OpenRouterApi | Backend::CadpadCloud => Vec::new(),
    }
}

pub struct Launch {
    pub child: Child,
    pub work_dir: PathBuf,
    /// Remove `work_dir` when the process ends. Durable chat directories stay.
    pub cleanup: bool,
}

/// Ids are passed as one CLI argument. Flags, whitespace and odd punctuation are rejected.
pub fn valid_session_id(id: &str) -> bool {
    (8..=200).contains(&id.len())
        && !id.starts_with('-')
        && id
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_'))
}

/// Codex config values are TOML basic strings; JSON string escaping is compatible.
fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

pub async fn spawn(request: LaunchRequest<'_>) -> Result<Launch> {
    let status = detect(request.backend).await;
    if !status.installed || !status.authenticated {
        return Err(Error::domain("LLM_NOT_CONFIGURED", status.detail));
    }
    let binary =
        PathBuf::from(status.path.ok_or_else(|| {
            Error::domain("LLM_NOT_CONFIGURED", "CLI executable path is missing")
        })?);
    if !request.bridge.mcp_executable.is_file() {
        return Err(Error::domain(
            "APP_UNAVAILABLE",
            "Cadpad MCP bridge is missing; restart through the desktop launcher",
        ));
    }
    let session = request.session.filter(|id| valid_session_id(id));
    let (work_dir, cleanup) = if let Some(dir) = request.work_dir {
        (dir.to_path_buf(), false)
    } else {
        (
            std::env::temp_dir().join(format!("cadpad-cli-{}", uuid::Uuid::new_v4())),
            true,
        )
    };
    tokio::fs::create_dir_all(&work_dir).await?;
    // Other programs do not accept Windows' internal path form.
    let work_dir = cadpad_core::platform::plain_path(&work_dir);
    let bridge = &Bridge {
        mcp_executable: cadpad_core::platform::plain_path(&request.bridge.mcp_executable),
        connection_file: cadpad_core::platform::plain_path(&request.bridge.connection_file),
    };
    let prompt = platform::prompt(
        request.prompt,
        match request.backend {
            Backend::CodexCli => LongPrompt::Input("-"),
            Backend::CursorCli | Backend::AntigravityCli => LongPrompt::File,
            _ => LongPrompt::Input("Follow the user's message from standard input."),
        },
        &work_dir,
    )
    .await?;
    let input = || match prompt.input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    };
    let mcp = json!({
        "mcpServers": {
            "cadpad": {
                "command": bridge.mcp_executable,
                "args": [
                    "--connection",
                    bridge.connection_file,
                    "--client-name",
                    request.client_name
                ]
            }
        }
    });
    let catalog = cadpad_core::tools::definitions_ref()
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let system = format!(
        "You are editing a Cadpad CAD document through the cadpad MCP server. \
         Call get_project with workspace_id={} first, then use explicit workspace_id and revision \
         on every Cadpad tool. The only modeling target is the supplied workspace, plus component models you open with open_native_model (or create_native_model): pass their returned workspace_id, revision and document_digest to edit_native. A linked component (part.link, component_sources or component_source) is edited in its own source file, not in the assembly. When a reply has used_by, tell the user which other models the change affects, and ask first only if a pin would break. \
         Use edit_native for native models. Chain draft_id and document_digest across edits, pass build=true on the final edit, and call get_job only for queued or running jobs. Prefer a parameter patch, then ordinary typed features, then an authored generator (set_generator, generator feature, detach_generator); use batch for one atomic undoable change. Never ask users to write code. \
         Keep millimetre units. Do not invent exact dimensions from pixels.

         Available Cadpad MCP commands (discover the input schemas you need through the connected server in one lookup when possible; reuse discovered schemas for the rest of the turn, and do not rediscover before each call):
{catalog}

         Modeling workflow: get_project first. Native .cadpad models are the default: use native_schema, get_native_document and native_graph, then edit_native (pass document_digest); do not translate them to Python. Use search_source across the project, optionally narrowing by path. Pass publication-hit entities directly to inspect and use their instance_id to correlate capture metadata. Read surrounding lines with read_source. Use read_source when you need the full file. Use trace_cad_edge for native edge adjacency and observed operation sites. For an STL edge use trace_mesh_edges, and use match_mesh_edge if the user identifies a corresponding CAD tab. Read-only lookup and edge tracing in that explicitly identified tab within this project are allowed. Use trace_part_source for a component publication site or linked asset path. Build each returned draft and poll get_job until terminal. A failed build leaves the previous model displayed; repair the draft rather than claiming success.          After success, get_project again and use inspect for geometry properties (mesh accuracy for STL) and capture_views with single=true to check the visible result. For multiple angles omit single; for before/after comparisons capture_views before editing, retain capture_id, then compare_views after building with current revision and pose_version.          If the project folder changed outside Cadpad, call redraw_canvas to re-present the viewport and re-check the disk, then poll get_project before capturing. redraw_canvas refreshes the file already on screen and does not open a different file. When you create a new model file, or rename the open file and write a replacement, call open_model on the project-relative path the user should see before you finish. A path written in the reply does not switch the canvas. Only claim a change is reflected in the canvas after verifying the committed revision. Words are enough for most replies. Call point_out only when the user asks where or which something is, seems unsure what you mean, or must pick between faces or features that words cannot tell apart. Do not use it to present finished work, to illustrate a summary, or for a part or feature that is obvious from its name. When you do use it, mark only what is unclear and write each name as [name](link) with the link that mark returned. Label marks with the same everyday words the reply uses. When the user asks how something moves, opens, turns or fits together, or a movement is easier to see than to read, call show_motion and write its link in the reply as [▶ short name](link). Take every axis from real geometry or a joint, never from guessed coordinates. When the moving part pushes, turns or carries others, call find_connections first and pass the right connections and the still parts, so the effect on those parts is shown too; if the reply lists left_behind parts that are really joined, or says a step was blocked, fix that or tell the user. If the reply says assumed is true, tell the user the movement is your assumption, not something the model defines. It does not check collisions, so do not say that parts clear each other because of it. Use managed asset tools for imports;          an STL reference mesh is not an editable parametric solid. For rigid tweaks on STL assets use transform_mesh. For a standalone STL, call inspect with local_context=true before any mesh edit. When the user picked faces, pass the picks straight to the selection tools and let Cadpad choose the edit: a face to round, or to follow a neighboring round, goes to round_mesh_corner (omit radius_mm unless the user gave one; Cadpad measures it from the neighboring round); a step, pad or slanted face whose end must be flush or level with another face or edge goes to make_mesh_flush with the out-of-level pick as face and the other as reference (or reference_edge for an edge): it raises (adds material) or lowers (removes material) the face's end onto the reference plane, or onto the level of the reference's extreme end when the reference is a wall, and change.reading states which and by how much. Height, top and bottom mean the model's +Z and -Z unless the user says otherwise; read a face's extent along Z from its reading (it reads Spans Z lo-hi mm, n mm tall), not from its width. A refusal that lists faces next to the reference is retryable: pick one of those and call again; an edge the user wants moved, dragged, snapped or lined up with another edge, a face or a point goes to move_mesh_edge with the edge pick as edge and exactly one of to_edge, to_face, to_point or offset_mm; a small face where two surfaces fail to line up (a step, sliver or seam) goes to remove_mesh_step with that face as face (add keep, a face or edge on the side that stays, when it asks which); a face to carry out to an edge or face, replacing any round, chamfer or ledge in between with a sharp corner (optionally at another face's height) goes to extend_mesh_face with that face as face, the stop pick as to_face or to_edge, and the height pick as level_with. Take a face's shape from its reading's surface type (a Plane is flat); do not infer slant from neighbouring faces. Use stage_mesh_edit only for edits those five do not cover; continue_plane only when the reading gives a cut plane and a boundary that contains the removed material. Build the returned draft so the edit becomes one revision of the open STL. Every staged edit returns change: read change.max_deviation_mm and change.reading, then after the build capture_views with single=true and frame_bounds set to the change bounds (instance_id model) to check the result, and tell the user how far the surface moved. Never call an edit done from the build status alone. MESH_EDIT_FAILED is terminal for that edit: tell the user what failed and stop; do not try other mesh operations to work around it. When a change is beyond the mesh tools (UNSUPPORTED_EDIT, or anything they do not cover), tell the user what is not supported and stop; offer to model the part as a native .cadpad document instead, and do that only if the user agrees. produced_by from trace_part_source can name a legacy Python builder: read_source can show its dimensions, but Cadpad no longer runs Python, so do not try to edit, build or open it. If builder_status is pending_conflict, tell the user which areas conflict and let them choose with resolve_builder_change (use_builder or keep_edits); never choose for them. inspect reports folded_triangles when a mesh face has triangles folded over themselves (coplanar, opposite-facing and overlapping); repair_mesh_folds removes them. Do not parse the STL, write a mesh script, use a shell, or paste builder code into the STL's generated view. A mesh selection's reading is the face; produced_by from trace_part_source is the only builder link, so do not infer one from the file name. replace_model points this workspace at another project STL, STEP or .cadpad file and builds it. Use check_printability for slicer triage (watertightness, build volume, feature size, overhangs) and re-run it after edits. When the user asks to prepare or preview an export of models or printable parts (such as \"export all parts needed to print X\"), call get_project with sections=[\"catalog\"] to find models and parts (checking source_entry, exported_from and fastener so you do not duplicate exported copies or include non-printed fasteners unless asked), then call open_export_dialog to select them in the Export dialog for preview. Keep export_stl for writing STLs into the project folder and export for a single downloadable artifact. When you export a model again after changing it, reuse the earlier paths (their exported_from names the model) so the files are updated; never add suffixes such as _v2 unless the user asks to keep both versions. Keep all other project calls scoped to this workspace, except on component models opened with open_native_model and earlier versions opened with open_model_version. When the user refers to an earlier design, find it with list_model_versions and examine it with open_model_version, which never changes the canvas.          Use the connected cadpad MCP commands directly rather than asking the user to run them.",
        request.workspace_id
    );
    let system = format!(
        "{system}\nProject folder: {}. This is the sole source of truth. Paths mentioned in old messages are historical context, not additional workspaces. Do not read, edit, synchronize or export to other project folders. Use Cadpad MCP for all model edits and managed exports. Never maintain a second copy of the model. Never use browser, JS, or computer-use/window-automation tools to access, inspect, or drive the Cadpad app or window; use only the connected cadpad MCP tools and workspace files.",
        request
            .project_directory
            .map(|path| cadpad_core::platform::plain_path(path).display().to_string())
            .unwrap_or_else(|| "unsaved Cadpad workspace".into())
    );
    let model = selected_model(request.model);
    let model_args: &[&str] = if model.is_empty() {
        &[]
    } else {
        &["--model", model]
    };
    let mut child = match request.backend {
        Backend::ClaudeCli => {
            let mcp_path = work_dir.join("mcp.json");
            tokio::fs::write(&mcp_path, serde_json::to_vec_pretty(&mcp)?).await?;
            let mut command = platform::command(&binary);
            command
                .current_dir(&work_dir)
                .env_remove("ANTHROPIC_API_KEY")
                .env_remove("ANTHROPIC_AUTH_TOKEN")
                .args(["-p", &prompt.argument, "--mcp-config"])
                .arg(&mcp_path)
                .args([
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--include-partial-messages",
                    "--permission-mode",
                    "acceptEdits",
                    "--tools",
                    "",
                    // Headless Claude cannot prompt to approve Cadpad MCP calls.
                    "--allowedTools",
                    "mcp__cadpad__*",
                    "--strict-mcp-config",
                    "--append-system-prompt",
                    &system,
                ])
                .args(model_args);
            if let Some(id) = session {
                command.args(["--resume", id]);
            }
            command
                .stdin(input())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        }
        Backend::CodexCli => {
            // Keep the user's normal CLI configuration, skills and authentication.
            // Override only this run's workspace permissions and Cadpad connection.
            let command_config = format!(
                "mcp_servers.cadpad.command={}",
                toml_string(&bridge.mcp_executable.display().to_string())
            );
            let args_config = format!(
                "mcp_servers.cadpad.args=[{}, {}, {}, {}]",
                toml_string("--connection"),
                toml_string(&bridge.connection_file.display().to_string()),
                toml_string("--client-name"),
                toml_string(request.client_name)
            );
            tokio::fs::write(work_dir.join("AGENTS.md"), system.as_bytes()).await?;
            let mut command = platform::command(&binary);
            command
                .current_dir(&work_dir)
                .env_remove("OPENAI_API_KEY")
                .env_remove("CODEX_API_KEY");
            // `exec resume` has no --sandbox flag; the same policy is a config override.
            if session.is_some() {
                command.args(["exec", "resume"]);
            } else {
                command.args(["exec", "--sandbox", "workspace-write"]);
            }
            command.args([
                "--json",
                "--skip-git-repo-check",
                "-c",
                "approval_policy=\"never\"",
                // approval_policy=never suppresses the prompt, so every MCP
                // tool call fails with "requires approval" unless the
                // Cadpad server is set to auto-approve its tools.
                "-c",
                "mcp_servers.cadpad.default_tools_approval_mode=\"approve\"",
            ]);
            if session.is_some() {
                command.args(["-c", "sandbox_mode=\"workspace-write\""]);
            }
            command.args(["-c", &command_config, "-c", &args_config]);
            if let Some(id) = session {
                command.arg(id);
            }
            command
                .arg(&prompt.argument)
                .args(model_args)
                .stdin(input())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        }
        Backend::CursorCli => {
            let cursor_dir = work_dir.join(".cursor");
            tokio::fs::create_dir_all(&cursor_dir).await?;
            tokio::fs::write(
                cursor_dir.join("mcp.json"),
                serde_json::to_vec_pretty(&mcp)?,
            )
            .await?;
            tokio::fs::write(work_dir.join("AGENTS.md"), system.as_bytes()).await?;
            let mut command = platform::command(&binary);
            command
                .current_dir(&work_dir)
                .env_remove("CURSOR_API_KEY")
                .args([
                    "-p",
                    &prompt.argument,
                    "--output-format",
                    "stream-json",
                    "--stream-partial-output",
                    "--force",
                    "--approve-mcps",
                    "--sandbox",
                    "enabled",
                    "--trust",
                ]);
            if let Some(id) = session {
                command.args(["--resume", id]);
            }
            command
                .arg("--workspace")
                .arg(&work_dir)
                .args(model_args)
                .stdin(input())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        }
        Backend::OpenCodeCli => {
            let config = opencode_config(bridge, request.client_name, &system);
            let mut command = platform::command(&binary);
            command
                .current_dir(&work_dir)
                .env("PWD", &work_dir)
                .env("OPENCODE_CONFIG_CONTENT", serde_json::to_string(&config)?)
                .args([
                    "run",
                    "--standalone",
                    "--format",
                    "json",
                    "--thinking",
                    "--agent",
                    "cadpad",
                ])
                .args(model_args);
            if let Some(id) = session {
                command.args(["--session", id]);
            }
            command
                .arg("--")
                .arg(&prompt.argument)
                .stdin(input())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        }
        Backend::AntigravityCli => {
            let agents_dir = work_dir.join(".agents");
            tokio::fs::create_dir_all(&agents_dir).await?;
            tokio::fs::write(
                agents_dir.join("mcp_config.json"),
                serde_json::to_vec_pretty(&mcp)?,
            )
            .await?;
            tokio::fs::write(work_dir.join("AGENTS.md"), system.as_bytes()).await?;
            let settings = json!({"trustedWorkspaces": [&work_dir]});
            let mut command = platform::command(&binary);
            command
                .current_dir(&work_dir)
                .args([
                    "-p",
                    &prompt.argument,
                    "--output-format",
                    "stream-json",
                    "--dangerously-skip-permissions",
                    "--settings",
                ])
                .arg(serde_json::to_string(&settings)?)
                .args(model_args);
            if let Some(id) = session {
                command.args(["--conversation", id]);
            }
            command
                .stdin(input())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        }
        Backend::AnthropicApi | Backend::OpenRouterApi | Backend::CadpadCloud => {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "API turns do not spawn a CLI",
            ));
        }
    }
    .map_err(|_| {
        Error::domain(
            "LLM_UNAVAILABLE",
            format!("Could not start {}", request.backend.label()),
        )
    })?;
    platform::feed(&mut child, prompt.input);
    Ok(Launch {
        child,
        work_dir,
        cleanup,
    })
}

/// OpenCode v2 configuration is scoped to this process. The dedicated agent
/// exposes Cadpad tools directly and prevents shell/file edits bypassing MCP.
fn opencode_config(bridge: &Bridge, client_name: &str, system: &str) -> Value {
    json!({
        "mcp": {"servers": {"cadpad": {
            "type": "local",
            "command": [bridge.mcp_executable, "--connection", bridge.connection_file, "--client-name", client_name],
            "codemode": false
        }}},
        "agents": {"cadpad": {
            "description": "Edit the active Cadpad document through MCP",
            "mode": "primary",
            "system": system,
            "permissions": [
                {"action": "*", "resource": "*", "effect": "deny"},
                {"action": "cadpad_*", "resource": "*", "effect": "allow"}
            ]
        }}
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// Visible answer text.
    Text(String),
    /// The current answer segment ended; the next text starts a new paragraph.
    TextBreak,
    /// Reasoning text, shown as a live "thinking" hint.
    Thinking(String),
    ThinkingDone,
    ToolStarted {
        id: Option<String>,
        name: String,
        /// A more specific label than the tool's generic default.
        label: Option<String>,
        /// The agent's own one-line reason for the call, when the CLI reports one.
        detail: Option<String>,
    },
    ToolFinished {
        id: Option<String>,
        name: String,
        error: bool,
        /// Short failure reason when `error` is true.
        message: Option<String>,
    },
    Usage(crate::provider::TokenUsage),
    /// One model request's prompt size and/or the model's context window.
    Context {
        tokens: Option<u64>,
        window: Option<u64>,
    },
    /// Provider conversation id, so the next turn can resume instead of replaying history.
    Session(String),
    Done,
}

/// Conversation id from a CLI event, when that event carries one.
fn conversation_id(value: &Value) -> Option<String> {
    for key in ["session_id", "sessionID", "thread_id", "conversation_id"] {
        if let Some(id) = session_text(value.get(key)) {
            return Some(id);
        }
    }
    for key in ["result", "init", "step_update"] {
        if let Some(id) = value.get(key).and_then(conversation_id) {
            return Some(id);
        }
    }
    session_text(value.get("thread").and_then(|thread| thread.get("id")))
}

fn session_text(value: Option<&Value>) -> Option<String> {
    let id = value?.as_str()?.trim();
    valid_session_id(id).then(|| id.to_string())
}

fn usage_then_done(value: &Value) -> Vec<StreamEvent> {
    let mut events = Vec::with_capacity(2);
    if let Some(usage) = value
        .get("usage")
        .or_else(|| value["result"].get("usage"))
        .and_then(crate::provider::TokenUsage::from_json)
    {
        events.push(StreamEvent::Usage(usage));
    }
    // Claude reports each model's window; take the largest model used.
    let window = value["modelUsage"]
        .as_object()
        .into_iter()
        .flat_map(|models| models.values())
        .filter_map(|model| model["contextWindow"].as_u64())
        .max();
    if window.is_some() {
        events.push(StreamEvent::Context {
            tokens: None,
            window,
        });
    }
    events.push(StreamEvent::Done);
    events
}

/// Normalizes `mcp__cadpad__build`, `cadpad-build` and similar to `build`.
pub fn tool_name(raw: &str) -> String {
    let raw = raw.trim();
    for prefix in ["mcp__cadpad__", "cadpad-", "cadpad__", "cadpad.", "cadpad_"] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    raw.to_string()
}

fn unwrap_meta_tool(name: String, args: Option<&Value>) -> (String, Option<Value>) {
    if !matches!(name.as_str(), "use_tool" | "call_tool") {
        return (name, args.cloned());
    }
    let parsed = match args {
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok(),
        Some(value) => Some(value.clone()),
        None => None,
    };
    if let Some(ref obj) = parsed
        && let Some(inner) = obj["name"]
            .as_str()
            .or_else(|| obj["tool"].as_str())
            .or_else(|| obj["tool_name"].as_str())
            .or_else(|| obj["toolName"].as_str())
    {
        let inner_args = obj
            .get("arguments")
            .or_else(|| obj.get("args"))
            .or_else(|| obj.get("input"))
            .cloned();
        return (tool_name(inner), inner_args);
    }
    (name, parsed)
}

/// Stateful JSONL parser for one CLI run. Each backend repeats information in
/// its stream (partial deltas and a final full message); this keeps exactly
/// one copy and turns the rest into segment boundaries.
#[derive(Default)]
pub struct StreamParser {
    backend: Option<Backend>,
    /// Claude tool_use id -> normalized tool name, to label tool results.
    claude_tools: std::collections::HashMap<String, String>,
    /// Claude content block index -> block type for the open message.
    claude_blocks: std::collections::HashMap<u64, String>,
    claude_streamed: bool,
    /// Cursor text streamed since the last segment boundary.
    cursor_segment: String,
    /// Antigravity tool step index -> call details, so completion keeps its name.
    antigravity_tools: std::collections::HashMap<u64, (String, Option<String>, Option<String>)>,
    /// Antigravity tool steps whose start was already reported.
    antigravity_started: std::collections::HashSet<u64>,
    /// Antigravity agent_response steps that streamed visible text.
    antigravity_text: std::collections::HashSet<u64>,
    /// Conversation id already emitted for this run.
    session: Option<String>,
}

impl StreamParser {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend: Some(backend),
            ..Self::default()
        }
    }

    pub fn parse(&mut self, line: &str) -> Vec<StreamEvent> {
        let line = line.trim();
        if line.is_empty() || line == "[DONE]" {
            return vec![];
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        let mut events = match self.backend {
            Some(Backend::ClaudeCli) => self.claude(&value),
            Some(Backend::CursorCli) => self.cursor(&value),
            Some(Backend::CodexCli) => codex(&value),
            Some(Backend::OpenCodeCli) => opencode(&value),
            Some(Backend::AntigravityCli) => self.antigravity(&value),
            _ => vec![],
        };
        if let Some(id) = conversation_id(&value)
            && self.session.as_deref() != Some(&id)
        {
            self.session = Some(id.clone());
            events.insert(0, StreamEvent::Session(id));
        }
        events
    }

    fn claude(&mut self, value: &Value) -> Vec<StreamEvent> {
        match value["type"].as_str().unwrap_or("") {
            "stream_event" => {
                let event = &value["event"];
                let index = event["index"].as_u64().unwrap_or(0);
                match event["type"].as_str().unwrap_or("") {
                    "content_block_start" => {
                        let kind = event["content_block"]["type"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        self.claude_blocks.insert(index, kind);
                        vec![]
                    }
                    "content_block_delta" => {
                        let delta = &event["delta"];
                        match delta["type"].as_str().unwrap_or("") {
                            "text_delta" => {
                                self.claude_streamed = true;
                                delta["text"]
                                    .as_str()
                                    .map(|text| vec![StreamEvent::Text(text.into())])
                                    .unwrap_or_default()
                            }
                            "thinking_delta" => delta["thinking"]
                                .as_str()
                                .map(|text| vec![StreamEvent::Thinking(text.into())])
                                .unwrap_or_default(),
                            _ => vec![],
                        }
                    }
                    "content_block_stop" => match self.claude_blocks.remove(&index).as_deref() {
                        Some("text") => vec![StreamEvent::TextBreak],
                        Some("thinking") => vec![StreamEvent::ThinkingDone],
                        _ => vec![],
                    },
                    _ => vec![],
                }
            }
            "assistant" => {
                let mut events = vec![];
                // Each assistant message is one model request; its prompt is the context now.
                if let Some(usage) =
                    crate::provider::TokenUsage::from_json(&value["message"]["usage"])
                {
                    events.push(StreamEvent::Context {
                        tokens: Some(usage.input_tokens).filter(|tokens| *tokens > 0),
                        window: None,
                    });
                }
                for block in value["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str().unwrap_or("") {
                        // Partial streaming already delivered this text.
                        "text" if !self.claude_streamed => {
                            if let Some(text) = block["text"].as_str() {
                                events.push(StreamEvent::Text(text.into()));
                                events.push(StreamEvent::TextBreak);
                            }
                        }
                        "tool_use" => {
                            let id = block["id"].as_str().map(str::to_string);
                            let raw_name = tool_name(block["name"].as_str().unwrap_or("tool"));
                            let (name, input) = unwrap_meta_tool(raw_name, Some(&block["input"]));
                            if let Some(id) = &id {
                                self.claude_tools.insert(id.clone(), name.clone());
                            }
                            let described = crate::activity::describe(&name, input.as_ref());
                            events.push(StreamEvent::ToolStarted {
                                id,
                                name,
                                label: described.label,
                                detail: block["input"]["description"]
                                    .as_str()
                                    .map(str::to_string)
                                    .or(described.detail),
                            });
                        }
                        _ => {}
                    }
                }
                events
            }
            "user" => value["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| block["type"] == "tool_result")
                .map(|block| {
                    let id = block["tool_use_id"].as_str().map(str::to_string);
                    let name = id
                        .as_ref()
                        .and_then(|id| self.claude_tools.get(id).cloned())
                        .unwrap_or_else(|| "tool".into());
                    let error = block["is_error"].as_bool().unwrap_or(false);
                    StreamEvent::ToolFinished {
                        id,
                        name,
                        error,
                        message: if error {
                            crate::activity::tool_error_message(block)
                        } else {
                            None
                        },
                    }
                })
                .collect(),
            "result" => usage_then_done(value),
            _ => vec![],
        }
    }
}

fn extract_cursor_name(call: &Value, args: &Value) -> Option<String> {
    call["toolName"]
        .as_str()
        .or_else(|| call["tool_name"].as_str())
        .or_else(|| call["name"].as_str())
        .or_else(|| call["function"]["name"].as_str())
        .or_else(|| args["toolName"].as_str())
        .or_else(|| args["tool_name"].as_str())
        .or_else(|| args["name"].as_str())
        .or_else(|| args["tool"].as_str())
        .filter(|name| !name.trim().is_empty())
        .map(tool_name)
}

fn cursor_tool(
    value: &Value,
) -> (
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    bool,
    Option<String>,
) {
    let id = value["call_id"]
        .as_str()
        .or_else(|| value["tool_call"]["toolCallId"].as_str())
        .map(str::to_string);
    let Some((key, call)) = value["tool_call"].as_object().and_then(|object| {
        object
            .iter()
            .find(|(key, _)| key.ends_with("ToolCall"))
            .or_else(|| object.iter().find(|(_, val)| val.is_object()))
    }) else {
        let fallback = extract_cursor_name(&value["tool_call"], value)
            .or_else(|| extract_cursor_name(value, &Value::Null))
            .unwrap_or_else(|| "tool".into());
        return (id, fallback, None, None, false, None);
    };
    let parsed_args;
    let args = match call.get("args").or_else(|| call.get("arguments")) {
        Some(Value::String(raw)) => {
            parsed_args = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
            &parsed_args
        }
        Some(other) => other,
        None => &Value::Null,
    };
    let raw_name = match key.as_str() {
        "mcpToolCall" | "mcp_tool_call" | "mcp" | "function" | "functionToolCall" | "tool"
        | "call" => extract_cursor_name(call, args)
            .or_else(|| extract_cursor_name(value, args))
            .unwrap_or_else(|| "tool".into()),
        "getMcpToolsToolCall" => "tool_schema".into(),
        other => format!("cursor:{}", other.trim_end_matches("ToolCall")),
    };
    let (name, unwrapped_args) = unwrap_meta_tool(raw_name, Some(args));
    let detail = call["description"].as_str().map(str::to_string);
    let described = crate::activity::describe(&name, unwrapped_args.as_ref());
    let result = &call["result"];
    let error = result.get("error").is_some()
        || result.get("failure").is_some()
        || result["success"]["isError"].as_bool().unwrap_or(false);
    let message = if error {
        crate::activity::tool_error_message(result)
            .or_else(|| crate::activity::tool_error_message(&result["error"]))
            .or_else(|| crate::activity::tool_error_message(&result["failure"]))
            .or_else(|| crate::activity::tool_error_message(&result["success"]))
    } else {
        None
    };
    (
        id,
        name,
        detail.or(described.detail),
        described.label,
        error,
        message,
    )
}

impl StreamParser {
    fn cursor(&mut self, value: &Value) -> Vec<StreamEvent> {
        let kind = value["type"].as_str().unwrap_or("");
        if kind != "assistant" {
            if kind == "tool_call" || kind == "thinking" {
                self.cursor_segment.clear();
            }
            return cursor(value);
        }
        let text = value["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| block["text"].as_str())
            .collect::<String>();
        if text.is_empty() {
            return vec![];
        }
        // With --stream-partial-output each segment streams as deltas and is
        // then repeated once in full (with or without timestamp_ms). The
        // repeat marks the segment boundary and is not shown again.
        if !self.cursor_segment.is_empty() && text == self.cursor_segment {
            self.cursor_segment.clear();
            return vec![StreamEvent::TextBreak];
        }
        if value.get("timestamp_ms").is_none() {
            // A whole message without preceding deltas (no partial output).
            self.cursor_segment.clear();
            return vec![StreamEvent::Text(text), StreamEvent::TextBreak];
        }
        self.cursor_segment.push_str(&text);
        vec![StreamEvent::Text(text)]
    }
}

fn cursor(value: &Value) -> Vec<StreamEvent> {
    match (
        value["type"].as_str().unwrap_or(""),
        value["subtype"].as_str().unwrap_or(""),
    ) {
        ("thinking", "delta") => value["text"]
            .as_str()
            .map(|text| vec![StreamEvent::Thinking(text.into())])
            .unwrap_or_default(),
        ("thinking", "completed") => vec![StreamEvent::ThinkingDone],
        ("tool_call", "started") => {
            let (id, name, detail, label, _, _) = cursor_tool(value);
            vec![StreamEvent::ToolStarted {
                id,
                name,
                label,
                detail,
            }]
        }
        ("tool_call", "completed") => {
            let (id, name, _, _, error, message) = cursor_tool(value);
            vec![StreamEvent::ToolFinished {
                id,
                name,
                error,
                message,
            }]
        }
        ("result", _) => usage_then_done(value),
        _ => vec![],
    }
}

fn codex(value: &Value) -> Vec<StreamEvent> {
    let kind = value["type"].as_str().unwrap_or("");
    // Current `codex exec --json`: item.started / item.updated / item.completed.
    if let Some(phase) = kind.strip_prefix("item.") {
        let item = &value["item"];
        let id = item["id"].as_str().map(str::to_string);
        return match (item["type"].as_str().unwrap_or(""), phase) {
            ("agent_message", "completed") => item["text"]
                .as_str()
                .map(|text| vec![StreamEvent::Text(text.into()), StreamEvent::TextBreak])
                .unwrap_or_default(),
            ("reasoning", "completed") => item["text"]
                .as_str()
                .map(|text| {
                    vec![
                        StreamEvent::Thinking(text.into()),
                        StreamEvent::ThinkingDone,
                    ]
                })
                .unwrap_or_default(),
            ("mcp_tool_call", "started") => {
                let raw_name = tool_name(item["tool"].as_str().unwrap_or("tool"));
                let (name, args) = unwrap_meta_tool(raw_name, item.get("arguments"));
                let described = crate::activity::describe(&name, args.as_ref());
                vec![StreamEvent::ToolStarted {
                    id,
                    name,
                    label: described.label,
                    detail: described.detail,
                }]
            }
            ("mcp_tool_call", "completed") => {
                let raw_name = tool_name(item["tool"].as_str().unwrap_or("tool"));
                let (name, _) = unwrap_meta_tool(raw_name, item.get("arguments"));
                let error =
                    item["status"] == "failed" || item.get("error").is_some_and(|e| !e.is_null());
                vec![StreamEvent::ToolFinished {
                    id,
                    name,
                    error,
                    message: if error {
                        crate::activity::tool_error_message(item)
                    } else {
                        None
                    },
                }]
            }
            ("command_execution", "started") => vec![StreamEvent::ToolStarted {
                id,
                name: "cli:command".into(),
                label: None,
                detail: item["command"].as_str().map(str::to_string),
            }],
            ("command_execution", "completed") => {
                let error = item["status"] == "failed";
                vec![StreamEvent::ToolFinished {
                    id,
                    name: "cli:command".into(),
                    error,
                    message: if error {
                        crate::activity::tool_error_message(item)
                    } else {
                        None
                    },
                }]
            }
            _ => vec![],
        };
    }
    match kind {
        "agent_message" | "message" => value["text"]
            .as_str()
            .or_else(|| value["message"].as_str())
            .map(|text| vec![StreamEvent::Text(text.into()), StreamEvent::TextBreak])
            .unwrap_or_default(),
        "agent_message_delta" | "message.delta" => value["delta"]
            .as_str()
            .or_else(|| value["text"].as_str())
            .map(|text| vec![StreamEvent::Text(text.into())])
            .unwrap_or_default(),
        "tool_call" | "function_call" => {
            let raw_name = tool_name(value["name"].as_str().unwrap_or("tool"));
            let (name, args) = unwrap_meta_tool(
                raw_name,
                value.get("arguments").or_else(|| value.get("input")),
            );
            let described = crate::activity::describe(&name, args.as_ref());
            vec![StreamEvent::ToolStarted {
                id: value["call_id"].as_str().map(str::to_string),
                name,
                label: described.label,
                detail: described.detail,
            }]
        }
        "tool_result" | "function_call_output" => {
            let error = value["is_error"].as_bool().unwrap_or(false);
            vec![StreamEvent::ToolFinished {
                id: value["call_id"].as_str().map(str::to_string),
                name: tool_name(value["name"].as_str().unwrap_or("tool")),
                error,
                message: if error {
                    crate::activity::tool_error_message(value)
                } else {
                    None
                },
            }]
        }
        "turn.completed" | "result" => usage_then_done(value),
        _ => vec![],
    }
}

fn opencode(value: &Value) -> Vec<StreamEvent> {
    let part = &value["part"];
    match value["type"].as_str().unwrap_or("") {
        "text" => part["text"]
            .as_str()
            .map(|text| vec![StreamEvent::Text(text.into()), StreamEvent::TextBreak])
            .unwrap_or_default(),
        "reasoning" => part["text"]
            .as_str()
            .map(|text| {
                vec![
                    StreamEvent::Thinking(text.into()),
                    StreamEvent::ThinkingDone,
                ]
            })
            .unwrap_or_default(),
        "tool_use" => {
            let id = part["callID"]
                .as_str()
                .or_else(|| part["id"].as_str())
                .map(str::to_string);
            let raw_name = tool_name(part["tool"].as_str().unwrap_or("tool"));
            let status = part["state"]["status"].as_str().unwrap_or("");
            if !matches!(status, "completed" | "error") {
                return vec![];
            }
            let (name, input) = unwrap_meta_tool(
                raw_name,
                part.get("state").and_then(|state| state.get("input")),
            );
            // OpenCode reports tools only after completion. Emit the pair so
            // the chat still records the call and its outcome.
            let described = crate::activity::describe(&name, input.as_ref());
            let error = status == "error";
            vec![
                StreamEvent::ToolStarted {
                    id: id.clone(),
                    name: name.clone(),
                    label: described.label,
                    detail: described.detail,
                },
                StreamEvent::ToolFinished {
                    id,
                    name,
                    error,
                    message: if error {
                        crate::activity::tool_error_message(&part["state"])
                            .or_else(|| crate::activity::tool_error_message(part))
                    } else {
                        None
                    },
                },
            ]
        }
        // A step is one model invocation; tool-calls finishes are not terminal.
        // Wait for EOF and the exit code even after a final stop, so later
        // errors or background work cannot be mistaken for success.
        _ => vec![],
    }
}

/// Antigravity exposes MCP tools through one generic `call_mcp_tool` step.
/// Translate it back to the Cadpad tool name so the chat can describe it.
fn antigravity_tool(raw: &str, parameters: &Value) -> (String, Option<String>, Option<String>) {
    if raw == "call_mcp_tool" {
        let tool = parameters["ToolName"]
            .as_str()
            .or_else(|| parameters["tool_name"].as_str())
            .unwrap_or("tool");
        let name = tool_name(tool);
        let arguments = parameters
            .get("Arguments")
            .or_else(|| parameters.get("arguments"))
            .filter(|value| !value.is_null());
        let described = crate::activity::describe(&name, arguments);
        return (name, described.label, described.detail);
    }
    if raw == "read_file"
        && let Some(path) = parameters["Path"].as_str()
        && path.contains("/mcp/")
        && path.ends_with(".json")
    {
        return ("tool_schema".into(), None, None);
    }
    let name = tool_name(raw);
    let described = crate::activity::describe(&name, Some(parameters));
    (name, described.label, described.detail)
}

impl StreamParser {
    fn antigravity(&mut self, value: &Value) -> Vec<StreamEvent> {
        match value["event"].as_str().unwrap_or("") {
            "step_update" => self.antigravity_step(&value["step_update"]),
            "result" => usage_then_done(value),
            _ => vec![],
        }
    }

    fn antigravity_step(&mut self, step: &Value) -> Vec<StreamEvent> {
        let index = step["step_index"].as_u64().unwrap_or(0);
        match step["step_type"].as_str().unwrap_or("") {
            "agent_response" => {
                let mut events = Vec::new();
                if let Some(text) = step["text_delta"].as_str()
                    && !text.is_empty()
                {
                    self.antigravity_text.insert(index);
                    events.push(StreamEvent::Text(text.into()));
                }
                if step["state"] == "DONE" && self.antigravity_text.remove(&index) {
                    events.push(StreamEvent::TextBreak);
                }
                events
            }
            "tool" => {
                let id = Some(index.to_string());
                let info = &step["tool_info"];
                let raw = info["name"]
                    .as_str()
                    .or_else(|| step["tool_name"].as_str())
                    .unwrap_or("tool");
                let described = antigravity_tool(raw, &info["parameters"]);
                match step["state"].as_str().unwrap_or("") {
                    "ACTIVE" => {
                        self.antigravity_started.insert(index);
                        self.antigravity_tools.insert(index, described.clone());
                        vec![StreamEvent::ToolStarted {
                            id,
                            name: described.0,
                            label: described.1,
                            detail: described.2,
                        }]
                    }
                    "DONE" | "ERROR" => {
                        let described = self.antigravity_tools.remove(&index).unwrap_or(described);
                        let started = self.antigravity_started.remove(&index);
                        let name = described.0;
                        let error = step["state"] == "ERROR" || info.get("error").is_some();
                        let finished = StreamEvent::ToolFinished {
                            id: id.clone(),
                            name: name.clone(),
                            error,
                            message: if error {
                                crate::activity::tool_error_message(info)
                                    .or_else(|| crate::activity::tool_error_message(step))
                            } else {
                                None
                            },
                        };
                        if started {
                            vec![finished]
                        } else {
                            vec![
                                StreamEvent::ToolStarted {
                                    id,
                                    name,
                                    label: described.1,
                                    detail: described.2,
                                },
                                finished,
                            ]
                        }
                    }
                    _ => vec![],
                }
            }
            _ => vec![],
        }
    }
}

/// One-line convenience for callers that only need the first event of a line.
pub fn parse_line(backend: Backend, line: &str) -> Option<StreamEvent> {
    StreamParser::new(backend).parse(line).into_iter().next()
}

fn protocol_error(backend: Backend, line: &str) -> Option<String> {
    let value = serde_json::from_str::<Value>(line).ok()?;
    match backend {
        Backend::OpenCodeCli if value["type"] == "error" => Some(
            value["error"]["message"]
                .as_str()
                .or_else(|| value["error"]["data"]["message"].as_str())
                .unwrap_or("OpenCode could not complete the turn")
                .to_string(),
        ),
        Backend::AntigravityCli
            if value["event"] == "result"
                && value["result"]["status"]
                    .as_str()
                    .is_some_and(|status| status != "SUCCESS") =>
        {
            Some(
                value["result"]["error"]
                    .as_str()
                    .unwrap_or("Antigravity could not complete the turn")
                    .to_string(),
            )
        }
        Backend::ClaudeCli
            if value["type"] == "result" && value["is_error"].as_bool() == Some(true) =>
        {
            Some(
                value["result"]
                    .as_str()
                    .or_else(|| value["error"]["message"].as_str())
                    .or_else(|| value["errors"].as_array()?.first()?.as_str())
                    .unwrap_or("Claude CLI could not complete the turn")
                    .to_string(),
            )
        }
        Backend::CursorCli
            if value["type"] == "result"
                && (value["subtype"] == "error" || value["is_error"].as_bool() == Some(true)) =>
        {
            Some(
                value["result"]
                    .as_str()
                    .or_else(|| value["error"]["message"].as_str())
                    .unwrap_or("Cursor CLI could not complete the turn")
                    .to_string(),
            )
        }
        Backend::CodexCli if matches!(value["type"].as_str(), Some("turn.failed" | "error")) => {
            Some(
                value["error"]["message"]
                    .as_str()
                    .or_else(|| value["message"].as_str())
                    .unwrap_or("Codex CLI could not complete the turn")
                    .to_string(),
            )
        }
        _ => None,
    }
}

fn format_stderr_tail(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lines: Vec<&str> = trimmed.lines().rev().take(6).collect();
    let snippet = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
    Some(snippet)
}

pub async fn drive(
    mut launch: Launch,
    backend: Backend,
    mut cancel: watch::Receiver<bool>,
    mut on_event: impl FnMut(StreamEvent),
) -> Result<()> {
    // Where stopping the CLI leaves programs it started running, this ends them.
    let tree = ProcessTree::of(&launch.child)?;
    // Drain stderr into a bounded tail buffer so a full pipe never blocks the
    // CLI, while preserving recent error output if the turn fails.
    let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let stderr_task = launch.child.stderr.take().map(|mut stderr| {
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 2048];
            while let Ok(read) = stderr.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let mut buf = tail.lock().unwrap();
                buf.extend_from_slice(&chunk[..read]);
                if buf.len() > 4096 {
                    let drop = buf.len() - 4096;
                    buf.drain(..drop);
                }
            }
        })
    });
    let result = async {
        let stdout = launch.child.stdout.take().ok_or_else(|| Error::domain("LLM_UNAVAILABLE", "CLI stdout unavailable"))?;
        let mut lines = BufReader::new(stdout).lines();
        let mut parser = StreamParser::new(backend);
        let mut done = false;
        loop {
            if *cancel.borrow() { return Err(Error::domain("CANCELLED", "Agent stopped")); }
            let next = tokio::select! {
                line = lines.next_line() => line,
                _ = cancel.changed() => return Err(Error::domain("CANCELLED", "Agent stopped")),
                _ = tokio::time::sleep(Duration::from_secs(120)) => return Err(Error::domain("LLM_UNAVAILABLE", "CLI produced no output for too long")),
            };
            match next {
                Ok(Some(line)) => {
                    if let Some(message) = protocol_error(backend, &line) {
                        return Err(Error::domain("LLM_UNAVAILABLE", message));
                    }
                    for event in parser.parse(&line) {
                        if matches!(event, StreamEvent::Done) { done = true; }
                        on_event(event);
                    }
                    // A terminal protocol result completes the answer. Some CLI
                    // versions keep their MCP connections and stdout open afterward.
                    if done { break; }
                }
                Ok(None) => break,
                Err(_) => return Err(Error::domain("LLM_UNAVAILABLE", "CLI stream was interrupted")),
            }
        }
        if *cancel.borrow() { return Err(Error::domain("CANCELLED", "Agent stopped")); }
        let status = tokio::select! {
            status = launch.child.wait() => status.map_err(|_| Error::domain("LLM_UNAVAILABLE", "CLI exited unexpectedly"))?,
            _ = cancel.changed() => return Err(Error::domain("CANCELLED", "Agent stopped")),
            _ = tokio::time::sleep(Duration::from_secs(2)) => {
                if done { return Ok(()); }
                return Err(Error::domain("LLM_UNAVAILABLE", "CLI closed its output but did not exit"));
            }
        };
        if !status.success() && !done {
            return Err(Error::domain("LLM_UNAVAILABLE", format!("{} exited with status {}", backend.label(), status.code().unwrap_or(-1))));
        }
        if !done && backend != Backend::OpenCodeCli {
            return Err(Error::domain("LLM_UNAVAILABLE", format!("{} ended without a final response", backend.label())));
        }
        Ok(())
    }.await;
    // Clean up both terminal-result processes and all failure/cancellation paths.
    if launch.child.try_wait().ok().flatten().is_none() {
        let _ = launch.child.kill().await;
    }
    drop(tree);
    if let Some(mut task) = stderr_task {
        if result.is_err() {
            // Give the reader a brief moment to flush buffered stderr after exit/kill.
            if tokio::time::timeout(Duration::from_millis(100), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        } else {
            task.abort();
            let _ = task.await;
        }
    }
    if launch.cleanup {
        let _ = tokio::fs::remove_dir_all(&launch.work_dir).await;
    }
    match result {
        Err(Error::Domain {
            code,
            message,
            details,
        }) if code != "CANCELLED" => {
            let tail = stderr_tail.lock().unwrap();
            let message = if let Some(snippet) = format_stderr_tail(&tail) {
                format!("{message}\n{snippet}")
            } else {
                message
            };
            Err(Error::Domain {
                code,
                message,
                details,
            })
        }
        other => other,
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn windows_paths_survive_the_generated_configuration() {
        let executable = Path::new(r"C:\Users\Zoë New\AppData\Local\Cadpad\mcp\cadpad-mcp.exe");
        let connection = Path::new(r"C:\tmp\new\connection.json");
        let config = opencode_config(
            &Bridge {
                mcp_executable: executable.into(),
                connection_file: connection.into(),
            },
            "Cadpad \"test\"",
            "",
        );
        let command = &config["mcp"]["servers"]["cadpad"]["command"];
        assert_eq!(command[0], executable.to_str().unwrap());
        assert_eq!(command[2], connection.to_str().unwrap());
        // TOML basic strings use the same escapes for these characters.
        assert_eq!(
            toml_string(r#"C:\new "x""#),
            r#""C:\\new \"x\"""#
        );
    }
}
