#[path = "plan_runner.rs"]
mod plan_runner;
pub use plan_runner::PlanAction;
use crate::{
    chat_images,
    cli::{self, Backend, Bridge, StreamEvent},
    cloud::CloudService,
    credentials::{Credentials, Secret},
    plan::{self, Ended, PauseReason, Plan, PlanState, TurnMode},
    provider::{
        Anthropic, Block, Message, OpenRouter, OutputClock, Provider, ProviderRequest, Role,
        StopReason, TokenUsage,
    },
    references::{self, AttachedReference, Attachments, ChatReference},
    runner::{self, ChatMessage, EmitProgress, Limits, Progress, Step, ToolState},
};
use cadpad_core::{Core, Error, JobState, Result, error_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::broadcast;

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub backend: Backend,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_timeout_minutes: Option<NonZeroU16>,
    /// Output cap for one reply on API-key providers; Cadpad Cloud sets its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_reply_tokens: Option<u32>,
}
/// Bounds for the user-set reply cap: below this, ordinary edits get cut off;
/// above it, no current provider accepts the request.
const REPLY_TOKENS_RANGE: std::ops::RangeInclusive<u32> = 1024..=200_000;
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Running,
    Cancelling,
    Cancelled,
    Succeeded,
    Failed,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Turn {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub chat_id: String,
    pub actor: String,
    pub state: TurnState,
    pub text: String,
    pub activity: String,
    pub error: Option<Value>,
    pub tool_calls: u32,
    pub rounds: u32,
    pub artifacts: Vec<Value>,
    pub started_at: u64,
    #[serde(default)]
    pub usage: TokenUsage,
    /// Live timeline of thinking, text segments and tool calls.
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "TurnMode::is_normal")]
    pub mode: TurnMode,
    /// Whether the last text step may still grow (no segment break since).
    #[serde(skip)]
    text_open: bool,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct AgentEvent {
    pub workspace_id: String,
    pub turn_id: String,
    pub kind: String,
    pub delta: Option<String>,
    pub turn: Option<Turn>,
    /// On a `plan` event: the chat and its plan as it now stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
}
/// Where a chat was started from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatOrigin {
    /// Typed in the Assistant composer.
    #[default]
    Assistant,
    /// Started from the Requirements section.
    Requirement,
}
#[derive(Clone, Serialize, Deserialize)]
struct Chat {
    id: String,
    title: String,
    created_at: u64,
    updated_at: u64,
    messages: Vec<ChatMessage>,
    last_turn: Option<Turn>,
    #[serde(default)]
    usage: TokenUsage,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    origin: ChatOrigin,
    /// Provider conversation behind this chat, when a CLI agent has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cli_session: Option<CliSession>,
}
/// A CLI agent's own conversation, resumed on the next turn of the chat.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
struct CliSession {
    backend: Backend,
    id: String,
}
impl Default for Chat {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: "New chat".into(),
            created_at: now(),
            updated_at: now(),
            messages: vec![],
            last_turn: None,
            usage: TokenUsage::default(),
            archived: false,
            origin: ChatOrigin::Assistant,
            cli_session: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct ChatBook {
    active_id: String,
    chats: Vec<Chat>,
}
impl Default for ChatBook {
    fn default() -> Self {
        let chat = Chat::default();
        Self {
            active_id: chat.id.clone(),
            chats: vec![chat],
        }
    }
}
impl ChatBook {
    fn current(&self) -> &Chat {
        self.chats
            .iter()
            .find(|chat| chat.id == self.active_id)
            .expect("selected chat exists")
    }
    fn current_mut(&mut self) -> &mut Chat {
        self.chats
            .iter_mut()
            .find(|chat| chat.id == self.active_id)
            .expect("selected chat exists")
    }
    /// Open an empty chat, reusing one instead of filling history with blank entries.
    fn open_new(&mut self) {
        if self.current().messages.is_empty() {
            return;
        }
        if let Some(empty) = self
            .chats
            .iter()
            .find(|chat| !chat.archived && chat.messages.is_empty())
        {
            self.active_id = empty.id.clone();
        } else {
            let chat = Chat::default();
            self.active_id = chat.id.clone();
            self.chats.push(chat);
        }
    }
    fn select(&mut self, id: &str) -> Result<()> {
        if !self
            .chats
            .iter()
            .any(|chat| chat.id == id && !chat.archived)
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "This chat does not belong to the current project",
            ));
        }
        self.active_id = id.into();
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredChats {
    Legacy(Vec<ChatMessage>),
    Book(ChatBook),
}
#[derive(Default)]
struct State {
    turns: HashMap<String, Turn>,
    active: HashMap<String, String>,
    conversations: HashMap<String, ChatBook>,
    changing_chats: HashSet<String>,
    /// Projects whose open chat changed since their chats were last saved.
    unsaved_selection: HashSet<String>,
    /// Plans being worked through, by chat. The chat is busy between steps too.
    running_plans: HashMap<String, PlanRun>,
    /// What was last written to each plan's file, by plan.
    plan_files: HashMap<String, String>,
}
/// Turns that may run at once across all chats.
const MAX_ACTIVE_TURNS: usize = 4;
struct PlanRun {
    workspace: String,
    stop: bool,
}
impl State {
    fn chat(&self, workspace: &str, chat_id: &str) -> Option<&Chat> {
        self.conversations
            .get(workspace)?
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
    }
    fn chat_mut(&mut self, workspace: &str, chat_id: &str) -> Option<&mut Chat> {
        self.conversations
            .get_mut(workspace)?
            .chats
            .iter_mut()
            .find(|chat| chat.id == chat_id)
    }
    /// Whether a turn or plan is running in the project, or in one chat of it.
    fn busy(&self, workspace: &str, chat_id: Option<&str>) -> bool {
        let here = |id: &str| chat_id.is_none_or(|chat| chat == id);
        self.running_plans
            .iter()
            .any(|(id, run)| run.workspace == workspace && here(id))
            || self
                .active
                .values()
                .filter_map(|id| self.turns.get(id))
                .any(|turn| turn.workspace_id == workspace && here(&turn.chat_id))
    }
}
/// A turn that was accepted and recorded, ready to run.
struct Prepared {
    turn: Turn,
    prompt: String,
    history: Vec<ChatMessage>,
    settings: Settings,
    pending: PendingReferences,
}
struct TurnRequest {
    workspace: String,
    /// The message as the chat stores it.
    prompt: String,
    /// What the model gets instead of `prompt`.
    sent: Option<String>,
    attachments: Attachments,
    chat_id: Option<String>,
    model_workspace: Option<String>,
    mode: TurnMode,
    /// The user asked for a plan, rather than replying to one.
    planning: bool,
}
pub trait ProviderFactory: Send + Sync {
    fn create(&self, settings: &Settings, key: Secret) -> Result<Arc<dyn Provider>>;
}
/// A read-only comparison of the user's prose with the exact canonical print.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProsePrintAdvisory {
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProsePrintResponse {
    warnings: Vec<String>,
}

async fn prose_print_cross_check(
    provider: Arc<dyn Provider>,
    prose: &str,
    canonical_print: &str,
    draft_hash: &str,
    compiled_hashes: &str,
) -> Result<ProsePrintAdvisory> {
    let system = "You are an independent read-only reviewer. Compare only the user's prose with Cadpad's canonical print for the same saved draft. Return JSON exactly as {\"warnings\":[\"...\"]}. Each warning must point to a concrete material meaning that appears missing, reversed, or changed between prose and print. If there is no such issue, return an empty list. Do not propose corrected requirements or IR, do not assess CAD geometry, do not approve or reject the requirement, and do not use tools.";
    let user = format!(
        "Saved draft identity: draft hash {draft_hash}; compiled hashes {compiled_hashes}.\n\nUSER PROSE:\n{prose}\n\nCANONICAL PRINT:\n{canonical_print}"
    );
    let request = ProviderRequest {
        system: system.into(),
        messages: vec![Message::text(Role::User, user)],
        tools: vec![],
        max_tokens: 700,
        conversation_id: None,
        turn_id: None,
        hint: None,
    };
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let emit: crate::provider::EmitText = Arc::new(|_| {});
    let reply = tokio::time::timeout(
        Duration::from_secs(30),
        provider.respond(request, cancel_rx, emit, OutputClock::new()),
    )
    .await
    .map_err(|_| {
        Error::domain(
            "AGENT_LIMIT",
            "The advisory cross-check reached its time limit",
        )
    })??;
    if !matches!(reply.stop, StopReason::EndTurn) {
        return Err(Error::domain(
            "LLM_PROTOCOL_ERROR",
            "The advisory provider returned an incomplete response",
        ));
    }
    let text = reply
        .content
        .into_iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text),
            _ => None,
        })
        .collect::<String>();
    let response: ProsePrintResponse = serde_json::from_str(text.trim()).map_err(|_| {
        Error::domain(
            "LLM_PROTOCOL_ERROR",
            "The advisory provider returned invalid warning data",
        )
    })?;
    let warnings = response
        .warnings
        .into_iter()
        .filter_map(|warning| {
            let warning = warning.trim();
            (!warning.is_empty() && warning.len() <= 600).then(|| warning.to_string())
        })
        .take(5)
        .collect();
    Ok(ProsePrintAdvisory { warnings })
}
pub struct DefaultProviderFactory;
impl ProviderFactory for DefaultProviderFactory {
    fn create(&self, settings: &Settings, key: Secret) -> Result<Arc<dyn Provider>> {
        match settings.backend {
            Backend::AnthropicApi => Ok(Arc::new(Anthropic::new(settings.model.clone(), key)?)),
            Backend::CadpadCloud => Ok(Arc::new(OpenRouter::managed(key)?)),
            Backend::OpenRouterApi => Ok(Arc::new(OpenRouter::new(settings.model.clone(), key)?)),
            _ => Err(Error::domain(
                "INVALID_REQUEST",
                "CLI backends do not use a direct API provider",
            )),
        }
    }
}
struct Inner {
    core: Core,
    root: PathBuf,
    settings: tokio::sync::Mutex<Settings>,
    credentials: Arc<dyn Credentials>,
    factory: Arc<dyn ProviderFactory>,
    bridge: Option<Bridge>,
    state: Mutex<State>,
    events: broadcast::Sender<AgentEvent>,
    limits: Limits,
    storage: tokio::sync::Mutex<()>,
}
#[derive(Clone)]
pub struct AgentService {
    inner: Arc<Inner>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn valid_workspace(workspace: &str) -> Result<()> {
    uuid::Uuid::parse_str(workspace)
        .map(|_| ())
        .map_err(|_| Error::domain("INVALID_REQUEST", "Invalid workspace ID"))
}
fn credentials_for(credentials: &Arc<dyn Credentials>, backend: Backend) -> Arc<dyn Credentials> {
    if backend == Backend::CadpadCloud {
        return Arc::new(crate::credentials::CadpadCloudCredentials);
    }
    credentials
        .scoped(backend)
        .unwrap_or_else(|| credentials.clone())
}
async fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || write_private(&path, &bytes))
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not save agent state"))?
}
/// Replace a file only the user can read, whole or not at all.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    #[cfg(not(windows))]
    let mut options = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> Result<()> {
        #[cfg(not(windows))]
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        let mut file = cadpad_core::windows_security::create_private_file(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        cadpad_core::platform::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}
/// Save a project's chats, with their pictures in files of their own.
async fn save_book(root: &Path, workspace: &str, mut book: ChatBook) -> Result<()> {
    let path = root.join("conversations").join(format!("{workspace}.json"));
    let images = root.join("chat-images").join(workspace);
    tokio::task::spawn_blocking(move || {
        let messages = book.chats.iter_mut().flat_map(|chat| &mut chat.messages);
        let used = chat_images::detach(&images, messages)?;
        write_private(&path, &serde_json::to_vec(&book)?)?;
        chat_images::prune(&images, &used);
        Ok(())
    })
    .await
    .map_err(|_| Error::domain("IO_ERROR", "Could not save agent state"))?
}
impl AgentService {
    pub async fn open(
        core: Core,
        root: PathBuf,
        credentials: Arc<dyn Credentials>,
        factory: Arc<dyn ProviderFactory>,
        limits: Limits,
    ) -> Result<Self> {
        Self::open_with_bridge(core, root, credentials, factory, limits, None).await
    }
    pub async fn open_with_bridge(
        core: Core,
        root: PathBuf,
        credentials: Arc<dyn Credentials>,
        factory: Arc<dyn ProviderFactory>,
        limits: Limits,
        bridge: Option<Bridge>,
    ) -> Result<Self> {
        tokio::fs::create_dir_all(root.join("conversations")).await?;
        let settings = tokio::fs::read(root.join("settings.json"))
            .await
            .ok()
            .and_then(|bytes| {
                if bytes.len() < 65536 {
                    serde_json::from_slice::<Settings>(&bytes).ok()
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let mut state = State::default();
        let mut entries = tokio::fs::read_dir(root.join("conversations")).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(workspace) = name.strip_suffix(".json") else {
                continue;
            };
            if valid_workspace(workspace).is_err() {
                continue;
            }
            let metadata = entry.metadata().await?;
            if !metadata.is_file() {
                continue;
            }
            if let Ok(bytes) = tokio::fs::read(entry.path()).await
                && let Ok(stored) = serde_json::from_slice::<StoredChats>(&bytes)
            {
                let mut book = match stored {
                    StoredChats::Book(book)
                        if !book.chats.is_empty()
                            && book.chats.iter().any(|chat| chat.id == book.active_id) =>
                    {
                        book
                    }
                    StoredChats::Book(_) => continue,
                    StoredChats::Legacy(messages) => {
                        let mut book = ChatBook::default();
                        let chat = book.current_mut();
                        chat.title = chat_title(&messages);
                        chat.messages = messages;
                        book
                    }
                };
                let images = root.join("chat-images").join(workspace);
                for chat in &mut book.chats {
                    for message in &mut chat.messages {
                        chat_images::attach(&images, message);
                    }
                    if let Some(plan) = newest_plan(&mut chat.messages) {
                        plan.recover(
                            PauseReason::Restarted,
                            "Cadpad closed while this plan was running.",
                        );
                    }
                }
                state.conversations.insert(workspace.into(), book);
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                core,
                root,
                settings: tokio::sync::Mutex::new(settings),
                credentials,
                factory,
                bridge,
                state: Mutex::new(state),
                events: broadcast::channel(256).0,
                limits,
                storage: tokio::sync::Mutex::new(()),
            }),
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.inner.events.subscribe()
    }
    /// Run an explicitly requested, no-tools review using the configured direct
    /// API provider. CLI backends are intentionally unsupported here: their
    /// normal integration is an MCP tool loop, which is not appropriate for a
    /// read-only advisory pass.
    pub async fn prose_print_advisory(
        &self,
        prose: &str,
        canonical_print: &str,
        draft_hash: &str,
        compiled_hashes: &str,
    ) -> Result<Option<ProsePrintAdvisory>> {
        if prose.len() > 32 * 1024 || canonical_print.len() > 32 * 1024 {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "The saved draft is too large for an advisory cross-check",
            ));
        }
        let settings = self.inner.settings.lock().await.clone();
        if settings.backend.is_cli()
            || (settings.backend.requires_model() && settings.model.trim().is_empty())
        {
            return Ok(None);
        }
        let credentials = credentials_for(&self.inner.credentials, settings.backend);
        let key = tokio::task::spawn_blocking(move || credentials.get())
            .await
            .map_err(|_| {
                Error::domain(
                    "CREDENTIAL_UNAVAILABLE",
                    "Could not access the system keychain",
                )
            })??;
        let Some(key) = key else {
            return Ok(None);
        };
        let provider = self.inner.factory.create(&settings, key)?;
        prose_print_cross_check(
            provider,
            prose,
            canonical_print,
            draft_hash,
            compiled_hashes,
        )
        .await
        .map(Some)
    }
    fn turn_timeout(&self, settings: &Settings) -> Duration {
        settings
            .turn_timeout_minutes
            .map(|minutes| Duration::from_secs(u64::from(minutes.get()) * 60))
            .unwrap_or(self.inner.limits.turn_timeout)
    }

    fn reply_tokens(&self, settings: &Settings) -> u32 {
        match settings.backend {
            Backend::AnthropicApi | Backend::OpenRouterApi => settings
                .max_reply_tokens
                .unwrap_or(self.inner.limits.reply_tokens),
            _ => self.inner.limits.reply_tokens,
        }
    }

    pub async fn settings(&self) -> Result<Value> {
        let settings = self.inner.settings.lock().await.clone();
        let detections = cli::detect_all().await;
        let configured = if settings.backend.is_cli() {
            detections
                .iter()
                .find(|item| item.backend == settings.backend)
                .is_some_and(|item| item.installed && item.authenticated)
                && self.inner.bridge.is_some()
        } else if settings.backend.requires_model() && settings.model.is_empty() {
            false
        } else {
            let credentials = credentials_for(&self.inner.credentials, settings.backend);
            tokio::task::spawn_blocking(move || crate::credentials::is_configured(&*credentials))
                .await
                .map_err(|_| {
                    Error::domain(
                        "CREDENTIAL_UNAVAILABLE",
                        "Could not access the system keychain",
                    )
                })??
        };
        Ok(json!({
            "provider": settings.backend.as_str(),
            "backend": settings.backend.as_str(),
            "model": if settings.backend == Backend::CadpadCloud { "" } else { cli::selected_model(&settings.model) },
            "turn_timeout_minutes": self.turn_timeout(&settings).as_secs_f64() / 60.0,
            "max_reply_tokens": settings.max_reply_tokens.unwrap_or(self.inner.limits.reply_tokens),
            "configured": configured,
            "credential_storage": if settings.backend.is_cli() {"local_cli"} else {"system_keychain"},
            "cli": detections,
            "bridge_available": self.inner.bridge.is_some(),
            "plans_available": !settings.backend.is_cli(),
        }))
    }
    pub async fn configure(
        &self,
        backend: String,
        model: String,
        api_key: Option<String>,
    ) -> Result<Value> {
        let backend = Backend::parse(&backend)?;
        let managed = backend == Backend::CadpadCloud;
        let model = if managed {
            String::new()
        } else {
            model.trim().to_string()
        };
        if backend.requires_model() {
            if cli::selected_model(&model).is_empty() {
                return Err(Error::domain("INVALID_PARAMETER", "Enter an API model ID"));
            }
        } else if !cli::legacy_default_model(&model) && cli::selected_model(&model).is_empty() {
            return Err(Error::domain("INVALID_PARAMETER", "Enter a model ID"));
        }
        if backend.is_cli() {
            if self.inner.bridge.is_none() {
                return Err(Error::domain(
                    "APP_UNAVAILABLE",
                    "CLI agents need the Cadpad MCP bridge",
                ));
            }
            let status = cli::detect(backend).await;
            if !status.installed || !status.authenticated {
                return Err(Error::domain("LLM_NOT_CONFIGURED", status.detail));
            }
        }
        let mut settings = self.inner.settings.lock().await;
        if backend.requires_model()
            && let Some(key) = api_key
        {
            let secret = Secret::new(key)?;
            let credentials = credentials_for(&self.inner.credentials, backend);
            tokio::task::spawn_blocking(move || credentials.set(secret))
                .await
                .map_err(|_| {
                    Error::domain("CREDENTIAL_UNAVAILABLE", "Could not save the API key")
                })??;
        }
        let next = Settings {
            backend,
            model: if backend.is_cli() {
                cli::selected_model(&model).to_string()
            } else {
                model
            },
            turn_timeout_minutes: settings.turn_timeout_minutes,
            max_reply_tokens: settings.max_reply_tokens,
        };
        write_json(&self.inner.root.join("settings.json"), &next).await?;
        *settings = next;
        drop(settings);
        self.settings().await
    }

    pub async fn set_turn_timeout(&self, minutes: u16) -> Result<()> {
        let minutes = NonZeroU16::new(minutes).ok_or_else(|| {
            Error::domain(
                "INVALID_PARAMETER",
                "Enter a time limit of at least one minute",
            )
        })?;
        let mut settings = self.inner.settings.lock().await;
        let mut next = settings.clone();
        next.turn_timeout_minutes = Some(minutes);
        write_json(&self.inner.root.join("settings.json"), &next).await?;
        *settings = next;
        Ok(())
    }

    pub async fn set_max_reply_tokens(&self, tokens: u32) -> Result<()> {
        if !REPLY_TOKENS_RANGE.contains(&tokens) {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                format!(
                    "Enter a reply length between {} and {} tokens",
                    REPLY_TOKENS_RANGE.start(),
                    REPLY_TOKENS_RANGE.end()
                ),
            ));
        }
        let mut settings = self.inner.settings.lock().await;
        let mut next = settings.clone();
        next.max_reply_tokens = Some(tokens);
        write_json(&self.inner.root.join("settings.json"), &next).await?;
        *settings = next;
        Ok(())
    }

    /// Models the selected provider can run. CLI catalogs come from the installed tool.
    pub async fn models(&self, backend: String) -> Result<Value> {
        let backend = if backend.trim().is_empty() {
            self.inner.settings.lock().await.backend
        } else {
            Backend::parse(&backend)?
        };
        let models = match backend {
            Backend::AnthropicApi => self.anthropic_models().await,
            Backend::OpenRouterApi => self.openrouter_models().await,
            _ => cli::list_models(backend).await,
        };
        Ok(json!(models))
    }
    async fn anthropic_models(&self) -> Vec<cli::ModelChoice> {
        let credentials = credentials_for(&self.inner.credentials, Backend::AnthropicApi);
        let key = match tokio::task::spawn_blocking(move || credentials.get()).await {
            Ok(Ok(Some(key))) => key,
            _ => return Vec::new(),
        };
        let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
        else {
            return Vec::new();
        };
        let Ok(response) = client
            .get("https://api.anthropic.com/v1/models")
            .header("x-api-key", key.expose())
            .header("anthropic-version", "2023-06-01")
            .send()
            .await
        else {
            return Vec::new();
        };
        if !response.status().is_success() {
            return Vec::new();
        }
        response
            .json::<Value>()
            .await
            .ok()
            .map(|value| cli::parse_anthropic_models(&value))
            .unwrap_or_default()
    }
    async fn openrouter_models(&self) -> Vec<cli::ModelChoice> {
        let credentials = credentials_for(&self.inner.credentials, Backend::OpenRouterApi);
        let key = match tokio::task::spawn_blocking(move || credentials.get()).await {
            Ok(Ok(key)) => key,
            _ => None,
        };
        let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
        else {
            return Vec::new();
        };
        let mut request = client.get("https://openrouter.ai/api/v1/models");
        if let Some(key) = key {
            request = request.bearer_auth(key.expose());
        }
        let Ok(response) = request.send().await else {
            return Vec::new();
        };
        if !response.status().is_success() {
            return Vec::new();
        }
        response
            .json::<Value>()
            .await
            .ok()
            .map(|value| cli::parse_openrouter_models(&value))
            .unwrap_or_default()
    }
    pub async fn forget_key(&self) -> Result<()> {
        let settings = self.inner.settings.lock().await;
        let backend = settings.backend;
        if backend == Backend::CadpadCloud {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Sign out in Cadpad Cloud settings",
            ));
        }
        let turns = {
            let mut state = self.inner.state.lock().unwrap();
            for run in state.running_plans.values_mut() {
                run.stop = true;
            }
            state.active.values().cloned().collect::<Vec<_>>()
        };
        for turn in turns {
            let _ = self.stop(&turn).await;
        }
        let credentials = credentials_for(&self.inner.credentials, backend);
        tokio::task::spawn_blocking(move || credentials.delete())
            .await
            .map_err(|_| Error::domain("CREDENTIAL_UNAVAILABLE", "Could not remove the API key"))?
    }
    pub fn conversation(&self, workspace: &str, chat_id: Option<&str>) -> Result<Value> {
        valid_workspace(workspace)?;
        let mut state = self.inner.state.lock().unwrap();
        let live = state
            .active
            .values()
            .filter_map(|id| state.turns.get(id))
            .filter(|turn| turn.workspace_id == workspace)
            .cloned()
            .collect::<Vec<_>>();
        let book = state.conversations.entry(workspace.into()).or_default();
        let chat = if let Some(id) = chat_id {
            book.chats
                .iter()
                .find(|chat| chat.id == id && !chat.archived)
                .ok_or_else(|| {
                    Error::domain(
                        "INVALID_REQUEST",
                        "This chat does not belong to the current project",
                    )
                })?
        } else {
            book.current()
        };
        let turn = live
            .into_iter()
            .find(|turn| turn.chat_id == chat.id)
            .or_else(|| chat.last_turn.clone());
        let mut chats = book.chats.iter().filter(|chat| !chat.messages.is_empty()).map(|chat| json!({"id": chat.id, "title": chat.title, "created_at": chat.created_at, "updated_at": chat.updated_at, "message_count": chat.messages.len(), "usage": chat.usage, "origin": chat.origin, "archived": chat.archived})).collect::<Vec<_>>();
        chats
            .sort_by_key(|chat| std::cmp::Reverse(chat["updated_at"].as_u64().unwrap_or_default()));
        Ok(
            json!({"messages": chat.messages, "turn": turn, "active_chat_id": book.active_id, "usage": chat.usage, "origin": chat.origin, "chats": chats}),
        )
    }
    /// One hit per chat whose title or one of whose visible messages holds every
    /// word of `query`, with a snippet from the newest such message.
    pub fn search_chats(&self, workspace: &str, query: &str) -> Result<Value> {
        valid_workspace(workspace)?;
        if query.trim().is_empty() {
            return Ok(json!({"hits": []}));
        }
        let chats = {
            let state = self.inner.state.lock().unwrap();
            state
                .conversations
                .get(workspace)
                .map(|book| {
                    book.chats
                        .iter()
                        .filter(|chat| !chat.messages.is_empty())
                        .map(|chat| {
                            let messages = chat.messages.iter().filter_map(searchable).collect();
                            (chat.id.clone(), chat.title.clone(), messages)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        Ok(json!({"hits": chat_hits(&chats, query)}))
    }
    /// Store the user's rating for a Cadpad Cloud assistant response turn.
    pub async fn rate_message(
        &self,
        workspace: &str,
        chat_id: &str,
        index: usize,
        rating: i8,
        cloud: &CloudService,
    ) -> Result<Value> {
        valid_workspace(workspace)?;
        if !matches!(rating, -1 | 0 | 1) {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Rating must be 1, -1, or 0",
            ));
        }
        if self.inner.settings.lock().await.backend != Backend::CadpadCloud {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Ratings are available for Cadpad Cloud responses",
            ));
        }
        let turn_id = {
            let state = self.inner.state.lock().unwrap();
            let chat = state
                .conversations
                .get(workspace)
                .and_then(|book| book.chats.iter().find(|chat| chat.id == chat_id))
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown chat"))?;
            let message = chat
                .messages
                .get(index)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown message"))?;
            if message.role != "assistant" {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Only assistant responses can be rated",
                ));
            }
            message.turn_id.clone().ok_or_else(|| {
                Error::domain("INVALID_REQUEST", "This response has no archived turn")
            })?
        };
        cloud.rate_chat_response(chat_id, &turn_id, rating).await?;
        {
            let mut state = self.inner.state.lock().unwrap();
            let chat = state
                .conversations
                .get_mut(workspace)
                .and_then(|book| book.chats.iter_mut().find(|chat| chat.id == chat_id))
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown chat"))?;
            let message = chat
                .messages
                .get_mut(index)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown message"))?;
            if message.turn_id.as_deref() != Some(turn_id.as_str()) {
                return Err(Error::domain(
                    "STALE_CHAT",
                    "The conversation changed. Reopen the chat and try again.",
                ));
            }
            message.rating = (rating != 0).then_some(rating);
            chat.updated_at = now();
        }
        self.persist_conversation(workspace).await?;
        Ok(json!({
            "conversation_id": chat_id,
            "turn_id": turn_id,
            "rating": (rating != 0).then_some(rating),
        }))
    }
    /// Switch history only while idle. Publish the selection after the file is saved.
    /// Undo the model changes made by the turns from user message `index` on in
    /// one chat, keeping changes from other chats and the user. The chat
    /// itself is unchanged; rewind it afterwards.
    pub async fn revert_chat(&self, workspace: &str, chat_id: &str, index: usize) -> Result<()> {
        self.finish_saving(workspace).await;
        let messages = self.messages_from(workspace, chat_id, index)?;
        self.revert_messages(workspace, messages).await
    }

    /// Undo the model changes of the turns these messages started.
    async fn revert_messages(&self, workspace: &str, messages: Vec<ChatMessage>) -> Result<()> {
        let mut groups: HashMap<String, HashSet<String>> = HashMap::new();
        // Changed component models, by workspace.
        let mut components = BTreeMap::<String, String>::new();
        for (at, message) in messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == "user")
        {
            let Some(actor) = message.actor.clone() else {
                if self
                    .untracked_turn_unchanged(workspace, &messages[at..])
                    .await?
                {
                    continue;
                }
                return Err(Error::domain(
                    "REVERT_CONFLICT",
                    "This chat has messages from before Cadpad recorded what each one changed, so their changes cannot be undone on their own.",
                ));
            };
            let target = message.model_workspace.as_deref().unwrap_or(workspace);
            for change in &message.component_changes {
                components.insert(change.workspace.clone(), change.path.clone());
                groups
                    .entry(change.workspace.clone())
                    .or_default()
                    .insert(actor.clone());
            }
            groups.entry(target.to_owned()).or_default().insert(actor);
        }
        let core = &self.inner.core;
        // Components first. Every target is checked before any is changed.
        let mut targets: Vec<_> = groups.into_iter().collect();
        targets.sort_by_key(|(target, _)| (!components.contains_key(target), target.clone()));
        let mut plans = Vec::new();
        let mut conflicts = Vec::new();
        let mut conflict_names = Vec::new();
        for (target, actors) in targets {
            let name = components
                .get(&target)
                .cloned()
                .unwrap_or_else(|| "the open model".into());
            if !core.has_workspace(&target).await {
                if components.contains_key(&target) {
                    return Err(Error::domain(
                        "APP_UNAVAILABLE",
                        format!("The history of {name} is gone. Nothing was changed."),
                    ));
                }
                continue;
            }
            let expected = core.get_project(&target).await?["revision"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            match core.plan_revert(&target, &expected, &actors).await {
                Ok(Some(plan)) => plans.push((target, name, plan)),
                Ok(None) => {}
                Err(Error::Domain {
                    code,
                    message,
                    details,
                }) if code == "REVERT_CONFLICT" => {
                    conflicts.push(if components.is_empty() {
                        message
                    } else {
                        format!("In {name}: {message}")
                    });
                    conflict_names
                        .extend(details["conflicts"].as_array().cloned().unwrap_or_default());
                }
                Err(error) => return Err(error),
            }
        }
        if !conflicts.is_empty() {
            return Err(Error::Domain {
                code: "REVERT_CONFLICT".into(),
                message: conflicts.join(" "),
                details: json!({ "conflicts": conflict_names }),
            });
        }
        let views = open_views(workspace, &messages);
        let changes = plans
            .into_iter()
            .map(|(id, name, plan)| PutBack {
                hidden: components.contains_key(&id) && !views.contains(&id),
                id,
                name,
                change: Change::Revert(plan),
            })
            .collect();
        self.put_back("revert", changes, views).await
    }

    /// Whether the first of `messages`, saved before turns recorded their
    /// actor, left its model alone: the revision is the same at the next message.
    async fn untracked_turn_unchanged(
        &self,
        workspace: &str,
        messages: &[ChatMessage],
    ) -> Result<bool> {
        let target = |m: &ChatMessage| m.model_workspace.clone().unwrap_or(workspace.to_owned());
        let checkpoint = |m: &ChatMessage| {
            if m.model_workspace.is_some() {
                m.model_checkpoint_revision.clone()
            } else {
                m.checkpoint_revision.clone()
            }
        };
        let (message, model) = (&messages[0], target(&messages[0]));
        let next = messages[1..]
            .iter()
            .find(|m| m.role == "user" && target(m) == model);
        let after = match next {
            Some(next) => checkpoint(next),
            None if self.inner.core.has_workspace(&model).await => {
                self.inner.core.get_project(&model).await?["revision"]
                    .as_str()
                    .map(str::to_owned)
            }
            None => None,
        };
        Ok(after.is_some() && after == checkpoint(message))
    }

    /// Return the models to their state before user message `index`: each
    /// component changed from that message on goes to its earliest earlier
    /// revision, and `model` (at `revision`) to `target` when given. Unlike
    /// `revert_chat` this also removes later edits.
    pub async fn restore_chat(
        &self,
        workspace: &str,
        chat_id: &str,
        index: usize,
        model: &str,
        revision: &str,
        target: Option<&str>,
    ) -> Result<()> {
        self.finish_saving(workspace).await;
        let messages = self.messages_from(workspace, chat_id, index)?;
        let mut targets: Vec<(String, String, String)> = Vec::new();
        for change in messages.iter().flat_map(|m| &m.component_changes) {
            if !targets.iter().any(|(id, ..)| *id == change.workspace) {
                targets.push((
                    change.workspace.clone(),
                    change.path.clone(),
                    change.before.clone(),
                ));
            }
        }
        // A component's own earlier revision wins over the chat checkpoint.
        if let Some(target) = target
            && !targets.iter().any(|(id, ..)| id == model)
        {
            targets.push((model.into(), "the open model".into(), target.into()));
        }
        let core = &self.inner.core;
        let mut plans = Vec::new();
        for (id, name, before) in targets {
            let current = core.check_restore(&id, &before).await.map_err(|error| {
                Error::domain(
                    error.code(),
                    format!("Could not restore {name}: {error}. Nothing was changed."),
                )
            })?;
            let Some(current) = current else { continue };
            if id == model && current != revision {
                return Err(Error::domain(
                    "REVISION_CONFLICT",
                    "The model changed. Try reverting again. Nothing was changed.",
                ));
            }
            plans.push((id, name, current, before));
        }
        let mut views = open_views(workspace, &messages);
        views.insert(model.to_owned());
        let changes = plans
            .into_iter()
            .map(|(id, name, current, before)| PutBack {
                hidden: !views.contains(&id),
                id,
                name,
                change: Change::Restore { current, before },
            })
            .collect();
        self.put_back("restore", changes, views).await
    }

    /// Apply checked changes. All are started before any is waited for, so the
    /// open model does not rebuild from a half-restored project in between.
    async fn put_back(
        &self,
        verb: &str,
        changes: Vec<PutBack>,
        views: BTreeSet<String>,
    ) -> Result<()> {
        let core = &self.inner.core;
        let mut running = VecDeque::<(String, String, cadpad_core::Job)>::new();
        let (mut done, mut saved) = (Vec::<String>::new(), Vec::<String>::new());
        let mut failure: Option<(Error, String)> = None;
        for change in changes {
            let started = loop {
                let started = match &change.change {
                    Change::Revert(plan) => core.apply_revert(plan.clone(), change.hidden).await,
                    Change::Restore { current, before } => {
                        core.restore_checkpoint(&change.id, current, before, change.hidden)
                            .await
                    }
                };
                match started {
                    // Too many unfinished builds: let the oldest one finish.
                    Err(error) if error.code() == "RESOURCE_LIMIT" && !running.is_empty() => {
                        let (id, name, job) = running.pop_front().unwrap();
                        match self.settle_job(&id, job).await {
                            Ok(()) => {
                                done.push(name);
                                saved.push(id);
                            }
                            Err(error) => {
                                failure = Some((error, name));
                                break None;
                            }
                        }
                    }
                    Err(error) => {
                        failure = Some((error, change.name.clone()));
                        break None;
                    }
                    Ok(job) => break Some(job),
                }
            };
            let Some(job) = started else { break };
            running.push_back((change.id, change.name, job));
        }
        for (id, name, job) in running {
            match self.settle_job(&id, job).await {
                Ok(()) => {
                    done.push(name);
                    saved.push(id);
                }
                Err(error) => {
                    failure.get_or_insert((error, name));
                }
            }
        }
        if let Some((error, name)) = failure {
            return Err(partial_failure(error, verb, &name, &done));
        }
        if saved.is_empty() {
            return Ok(());
        }
        // The files are back; a view that cannot follow now is reloaded by the
        // app's own file watching, so this never fails the restore.
        for view in views.iter().filter(|view| !saved.contains(view)) {
            if !core.has_workspace(view).await {
                continue;
            }
            match core.follow_components(view, &saved).await {
                Ok(Some(job)) => {
                    // An earlier result is there in a moment; do not hold the
                    // chat for a real rebuild.
                    let _ = tokio::time::timeout(FOLLOW_WAIT, self.settle_job(view, job)).await;
                }
                Ok(None) => {}
                Err(error) => eprintln!("cadpad: {view} did not follow the {verb}: {error}"),
            }
        }
        Ok(())
    }

    /// The chat's messages from user message `index` on, while the project is idle.
    fn messages_from(
        &self,
        workspace: &str,
        chat_id: &str,
        index: usize,
    ) -> Result<Vec<ChatMessage>> {
        let mut messages = self.idle_messages(workspace, chat_id)?;
        if !messages
            .get(index)
            .is_some_and(|message| message.role == "user")
        {
            return Err(Error::domain("INVALID_REQUEST", "Choose a user message"));
        }
        Ok(messages.split_off(index))
    }

    /// All messages of a chat, while the project is idle.
    fn idle_messages(&self, workspace: &str, chat_id: &str) -> Result<Vec<ChatMessage>> {
        valid_workspace(workspace)?;
        let state = self.inner.state.lock().unwrap();
        if state.changing_chats.contains(workspace) || state.busy(workspace, None) {
            return Err(Error::domain(
                "AGENT_BUSY",
                "Wait for the assistant to finish or stop it first",
            ));
        }
        let chat = state
            .chat(workspace, chat_id)
            .filter(|chat| !chat.archived)
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown chat"))?;
        Ok(chat.messages.clone())
    }

    async fn settle_job(&self, workspace: &str, mut job: cadpad_core::Job) -> Result<()> {
        while matches!(job.state, JobState::Queued | JobState::Running) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            job = self.inner.core.get_job(workspace, &job.id).await?;
        }
        if job.state != JobState::Succeeded {
            return Err(Error::domain("BUILD_FAILED", "The model did not build"));
        }
        Ok(())
    }
    /// Wait out turns that have ended but are still being saved. Their end is
    /// already visible, so the user or the message queue may act on it, and
    /// saving a long chat takes a while.
    async fn finish_saving(&self, workspace: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            let saving = {
                let state = self.inner.state.lock().unwrap();
                state
                    .active
                    .values()
                    .filter_map(|id| state.turns.get(id))
                    .any(|turn| {
                        turn.workspace_id == workspace
                            && !matches!(turn.state, TurnState::Running | TurnState::Cancelling)
                    })
            };
            if !saving {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    /// Open a new or existing chat. Only the selection changes, so the reply does
    /// not wait for the save: a project's chats hold every attached image, and
    /// writing them all can take seconds.
    async fn open_chat(
        &self,
        workspace: &str,
        action: &str,
        chat_id: Option<&str>,
    ) -> Result<Value> {
        if !self.inner.core.has_workspace(workspace).await {
            return Err(Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
        }
        // A change being saved replaces the chats when it is done, so let it finish.
        let changing = self
            .inner
            .state
            .lock()
            .unwrap()
            .changing_chats
            .contains(workspace);
        let storage = if changing {
            Some(self.inner.storage.lock().await)
        } else {
            None
        };
        let save = {
            let mut state = self.inner.state.lock().unwrap();
            if state.changing_chats.contains(workspace) {
                return Err(Error::domain(
                    "AGENT_BUSY",
                    "Wait for the assistant to finish or stop it before changing chats",
                ));
            }
            let book = state.conversations.entry(workspace.into()).or_default();
            let previous = book.active_id.clone();
            if action == "new" {
                book.open_new();
            } else {
                book.select(
                    chat_id.ok_or_else(|| Error::domain("INVALID_REQUEST", "Choose a chat"))?,
                )?;
            }
            // One waiting save covers every change made before it starts.
            book.active_id != previous && state.unsaved_selection.insert(workspace.into())
        };
        drop(storage);
        if save {
            let service = self.clone();
            let workspace = workspace.to_string();
            tokio::spawn(async move {
                let _guard = service.inner.storage.lock().await;
                let unsaved = service
                    .inner
                    .state
                    .lock()
                    .unwrap()
                    .unsaved_selection
                    .contains(&workspace);
                // Saving a message in the meantime saved the selection too.
                if unsaved && let Err(error) = service.write_book(&workspace).await {
                    eprintln!("cadpad: could not save the open chat: {error}");
                }
            });
        }
        self.conversation(workspace, None)
    }
    pub async fn change_chat(
        &self,
        workspace: &str,
        action: &str,
        chat_id: Option<&str>,
    ) -> Result<Value> {
        valid_workspace(workspace)?;
        if matches!(action, "new" | "select") {
            return self.open_chat(workspace, action, chat_id).await;
        }
        self.finish_saving(workspace).await;
        if !self.inner.core.has_workspace(workspace).await {
            return Err(Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
        }
        let _storage = self.inner.storage.lock().await;
        let next = {
            let mut state = self.inner.state.lock().unwrap();
            if state.changing_chats.contains(workspace)
                || (!action.starts_with("fork:") && state.busy(workspace, chat_id))
            {
                return Err(Error::domain(
                    "AGENT_BUSY",
                    "Wait for the assistant to finish or stop it before changing chats",
                ));
            }
            let mut book = state
                .conversations
                .get(workspace)
                .cloned()
                .unwrap_or_default();
            match action {
                "remove" | "restore" => {
                    let id =
                        chat_id.ok_or_else(|| Error::domain("INVALID_REQUEST", "Choose a chat"))?;
                    let chat = book
                        .chats
                        .iter_mut()
                        .find(|chat| chat.id == id)
                        .ok_or_else(|| {
                            Error::domain(
                                "INVALID_REQUEST",
                                "This chat does not belong to the current project",
                            )
                        })?;
                    chat.archived = action == "remove";
                    if action == "remove" && book.active_id == id {
                        if let Some(other) = book
                            .chats
                            .iter()
                            .filter(|chat| !chat.archived && !chat.messages.is_empty())
                            .max_by_key(|chat| chat.updated_at)
                        {
                            book.active_id = other.id.clone();
                        } else if let Some(empty) = book
                            .chats
                            .iter()
                            .find(|chat| !chat.archived && chat.messages.is_empty())
                        {
                            book.active_id = empty.id.clone();
                        } else {
                            let empty = Chat::default();
                            book.active_id = empty.id.clone();
                            book.chats.push(empty);
                        }
                    }
                }
                action if action.starts_with("rewind:") => {
                    let index = action[7..]
                        .parse::<usize>()
                        .map_err(|_| Error::domain("INVALID_REQUEST", "Invalid message"))?;
                    let id =
                        chat_id.ok_or_else(|| Error::domain("INVALID_REQUEST", "Choose a chat"))?;
                    let chat = book
                        .chats
                        .iter_mut()
                        .find(|chat| chat.id == id && !chat.archived)
                        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown chat"))?;
                    if !chat
                        .messages
                        .get(index)
                        .is_some_and(|message| message.role == "user")
                    {
                        return Err(Error::domain("INVALID_REQUEST", "Choose a user message"));
                    }
                    chat.messages.truncate(index);
                    // The plan goes back to how it stood then, or away with its request.
                    if let Some(plan) = newest_plan(&mut chat.messages) {
                        plan.recover(PauseReason::Stopped, "The conversation was rewound.");
                        plan.last_revision = None;
                    }
                    if chat.messages.is_empty() {
                        chat.usage = TokenUsage::default();
                    }
                    // The provider still has the removed turns. The next message starts a new one.
                    chat.cli_session = None;
                    chat.last_turn = None;
                    chat.updated_at = now();
                    book.active_id = id.into();
                }
                action if action.starts_with("fork:") => {
                    let index = action[5..]
                        .parse::<usize>()
                        .map_err(|_| Error::domain("INVALID_REQUEST", "Invalid message"))?;
                    let id =
                        chat_id.ok_or_else(|| Error::domain("INVALID_REQUEST", "Choose a chat"))?;
                    let source = book
                        .chats
                        .iter()
                        .find(|chat| chat.id == id && !chat.archived)
                        .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown chat"))?;
                    if !source
                        .messages
                        .get(index)
                        .is_some_and(|message| message.role == "user")
                    {
                        return Err(Error::domain("INVALID_REQUEST", "Choose a user message"));
                    }
                    let fork = fork_chat(source, index);
                    book.active_id = fork.id.clone();
                    book.chats.push(fork);
                }
                _ => return Err(Error::domain("INVALID_REQUEST", "Unknown chat action")),
            }
            state.changing_chats.insert(workspace.into());
            book
        };
        let saved = save_book(&self.inner.root, workspace, next.clone()).await;
        {
            let mut state = self.inner.state.lock().unwrap();
            state.changing_chats.remove(workspace);
            if saved.is_ok() {
                state.conversations.insert(workspace.into(), next);
            }
        }
        saved?;
        self.conversation(workspace, None)
    }
    /// Whether the assistant is working in any chat.
    pub fn has_active_turns(&self) -> bool {
        let state = self.inner.state.lock().unwrap();
        !state.active.is_empty() || !state.running_plans.is_empty()
    }
    pub fn turn(&self, id: &str) -> Result<Turn> {
        self.inner
            .state
            .lock()
            .unwrap()
            .turns
            .get(id)
            .cloned()
            .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown agent turn"))
    }
    pub async fn start(&self, workspace: String, prompt: String) -> Result<Turn> {
        self.start_with(workspace, prompt, Attachments::default())
            .await
    }
    /// Starts a turn with viewport references. They are validated against the
    /// committed revision now, so a stale selection fails before any work starts.
    pub async fn start_with(
        &self,
        workspace: String,
        prompt: String,
        attachments: Attachments,
    ) -> Result<Turn> {
        self.start_in_chat(workspace, prompt, attachments, None)
            .await
    }
    pub async fn start_in_chat(
        &self,
        workspace: String,
        prompt: String,
        attachments: Attachments,
        expected_chat: Option<String>,
    ) -> Result<Turn> {
        self.start_in_chat_for_model(workspace, prompt, attachments, expected_chat, None)
            .await
    }
    /// Keep conversations on the project while modeling the explicitly focused view.
    pub async fn start_in_chat_for_model(
        &self,
        workspace: String,
        prompt: String,
        attachments: Attachments,
        expected_chat: Option<String>,
        model_workspace: Option<String>,
    ) -> Result<Turn> {
        self.start_in_mode(
            workspace,
            prompt,
            attachments,
            expected_chat,
            model_workspace,
            TurnMode::Normal,
        )
        .await
    }
    /// Start a normal or a planning turn. A reply in a chat with an open plan
    /// is about that plan: it answers the question a step asked, or revises it.
    pub async fn start_in_mode(
        &self,
        workspace: String,
        prompt: String,
        attachments: Attachments,
        expected_chat: Option<String>,
        model_workspace: Option<String>,
        mode: TurnMode,
    ) -> Result<Turn> {
        let planning = match mode {
            TurnMode::Normal | TurnMode::Compact => false,
            TurnMode::Plan => true,
            TurnMode::PlanStep { .. } => {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "Plan steps start from an approved plan",
                ));
            }
        };
        self.finish_saving(&workspace).await;
        let mut request = TurnRequest {
            workspace,
            prompt,
            sent: None,
            attachments,
            chat_id: expected_chat,
            model_workspace,
            mode,
            planning,
        };
        let cli = self.inner.settings.lock().await.backend.is_cli();
        if request.mode == TurnMode::Compact {
            if cli {
                return Err(Error::domain(
                    "CAPABILITY_DISABLED",
                    "This assistant manages its own context. Compacting needs Cadpad Cloud or an API key",
                ));
            }
            let empty = {
                let state = self.inner.state.lock().unwrap();
                state.conversations.get(&request.workspace).is_none_or(|book| {
                    let id = request.chat_id.as_deref().unwrap_or(&book.active_id);
                    book.chats
                        .iter()
                        .find(|chat| chat.id == id)
                        .is_none_or(|chat| chat.messages.is_empty())
                })
            };
            if empty {
                return Err(Error::domain(
                    "INVALID_REQUEST",
                    "There is nothing to compact in this chat yet",
                ));
            }
            request.sent = Some(runner::COMPACT_REQUEST.into());
        } else if cli {
            if planning {
                return Err(plan_runner::unsupported());
            }
        } else if request.attachments.origin == ChatOrigin::Assistant
            && let Some((chat_id, plan)) =
                self.open_plan(&request.workspace, request.chat_id.as_deref())
        {
            let asked = plan
                .pause
                .as_ref()
                .filter(|pause| pause.reason == PauseReason::Question);
            if let Some(asked) = asked
                && !planning
            {
                let question = asked.message.clone();
                return self.answer_plan(request, chat_id, plan, &question).await;
            }
            let note = if planning {
                plan::revision_note(&plan)
            } else {
                plan::build_note(&plan)
            };
            request.sent = Some(format!("{note}{}", request.prompt));
        }
        let prepared = self.prepare_turn(request).await?;
        let turn = prepared.turn.clone();
        let service = self.clone();
        tokio::spawn(async move { service.execute(prepared).await });
        Ok(turn)
    }
    /// Check a request and record it as the chat's running turn.
    async fn prepare_turn(&self, request: TurnRequest) -> Result<Prepared> {
        let TurnRequest {
            workspace,
            prompt,
            sent,
            attachments,
            chat_id: expected_chat,
            model_workspace,
            mode,
            planning,
        } = request;
        if std::env::var_os("CADPAD_DISABLE_AGENT").is_some() {
            return Err(Error::domain(
                "CAPABILITY_DISABLED",
                "The agent is disabled by configuration. Native documents, source and the last valid revision remain readable.",
            ));
        }
        valid_workspace(&workspace)?;
        let model_workspace = model_workspace.unwrap_or_else(|| workspace.clone());
        valid_workspace(&model_workspace)?;
        if model_workspace != workspace
            && self
                .inner
                .core
                .model_parent(&model_workspace)
                .await
                .as_deref()
                != Some(workspace.as_str())
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "The selected model does not belong to this project",
            ));
        }
        references::validate_image(&attachments.image)?;
        references::validate_images(&attachments.images)?;
        let all_images = attachments.all_images();
        let folders = references::validate_folders(&attachments.folders)?;
        if prompt.trim().is_empty() {
            return Err(Error::domain("INVALID_REQUEST", "Enter a request"));
        }
        if !self.inner.core.has_workspace(&workspace).await {
            return Err(Error::domain("APP_UNAVAILABLE", "Unknown workspace"));
        }
        let checkpoint = self.inner.core.get_project(&workspace).await?["revision"]
            .as_str()
            .map(str::to_owned);
        let model_checkpoint = if model_workspace != workspace {
            self.inner
                .core
                .get_project(&model_workspace)
                .await
                .ok()
                .and_then(|model| model["revision"].as_str().map(str::to_owned))
        } else {
            None
        };
        let letter_offset = {
            let state = self.inner.state.lock().unwrap();
            state
                .conversations
                .get(&workspace)
                .and_then(|book| {
                    let target = expected_chat.as_deref().unwrap_or(book.active_id.as_str());
                    book.chats.iter().find(|chat| chat.id == target)
                })
                .map(|chat| {
                    chat.messages
                        .iter()
                        .map(|message| message.references.len())
                        .sum::<usize>()
                })
                .unwrap_or(0)
        };
        let chips = if attachments.references.is_empty() {
            vec![]
        } else {
            let mut projects = std::collections::BTreeMap::new();
            for reference in &attachments.references {
                let target_ws = reference
                    .workspace_id
                    .as_deref()
                    .unwrap_or(&model_workspace);
                if projects.contains_key(target_ws) {
                    continue;
                }
                valid_workspace(target_ws)?;
                if target_ws != workspace
                    && self.inner.core.model_parent(target_ws).await.as_deref()
                        != Some(workspace.as_str())
                {
                    return Err(Error::domain(
                        "INVALID_REQUEST",
                        "A referenced model does not belong to this project",
                    ));
                }
                let project = self.inner.core.get_project(target_ws).await?;
                projects.insert(target_ws.to_string(), project);
            }
            references::summarize_multi_from(
                &projects,
                &model_workspace,
                &attachments.references,
                letter_offset,
            )?
        };
        let settings = self.inner.settings.lock().await.clone();
        if settings.backend.is_cli() {
            if self.inner.bridge.is_none() {
                return Err(Error::domain(
                    "APP_UNAVAILABLE",
                    "CLI agents need the Cadpad MCP bridge",
                ));
            }
        } else if settings.backend.requires_model() && settings.model.is_empty() {
            return Err(Error::domain(
                "LLM_NOT_CONFIGURED",
                "Choose a provider in the agent settings",
            ));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let actor = format!("builtin:{id}");
        let mut turn = Turn {
            id: id.clone(),
            workspace_id: workspace.clone(),
            chat_id: String::new(),
            actor,
            state: TurnState::Running,
            text: String::new(),
            activity: format!("Waiting for {}", settings.backend.label()),
            error: None,
            tool_calls: 0,
            rounds: 0,
            artifacts: vec![],
            started_at: now(),
            // Known before the first model call, so the app can show it at once.
            usage: TokenUsage {
                turn_budget: (!settings.backend.is_cli() && self.inner.limits.token_budget > 0)
                    .then_some(self.inner.limits.token_budget),
                ..TokenUsage::default()
            },
            steps: vec![],
            mode: mode.clone(),
            text_open: false,
        };
        let step_notes;
        let (history, previous_chat) = {
            let mut state = self.inner.state.lock().unwrap();
            let target_chat = expected_chat.as_deref().or_else(|| {
                state
                    .conversations
                    .get(&workspace)
                    .map(|book| book.active_id.as_str())
            });
            if state.changing_chats.contains(&workspace)
                || state
                    .active
                    .values()
                    .filter_map(|id| state.turns.get(id))
                    .any(|turn| {
                        turn.workspace_id == workspace && Some(turn.chat_id.as_str()) == target_chat
                    })
                || mode.step().is_none()
                    && target_chat.is_some_and(|chat| state.running_plans.contains_key(chat))
            {
                return Err(Error::domain(
                    "AGENT_BUSY",
                    "Stop or wait for the current agent turn in this workspace",
                ));
            }
            if state.active.len() >= MAX_ACTIVE_TURNS {
                return Err(Error::domain(
                    "AGENT_BUSY",
                    "Four agent turns are already running; stop or wait for one to finish",
                ));
            }
            while state.turns.len() >= 128 {
                let retired = state
                    .turns
                    .values()
                    .filter(|turn| {
                        matches!(
                            turn.state,
                            TurnState::Succeeded | TurnState::Failed | TurnState::Cancelled
                        )
                    })
                    .min_by_key(|turn| turn.started_at)
                    .map(|turn| turn.id.clone());
                if let Some(id) = retired {
                    state.turns.remove(&id);
                } else {
                    break;
                }
            }
            let book = state.conversations.entry(workspace.clone()).or_default();
            if let Some(id) = expected_chat.as_ref() {
                if !book
                    .chats
                    .iter()
                    .any(|chat| chat.id == *id && !chat.archived)
                {
                    return Err(Error::domain(
                        "STALE_CHAT",
                        "The selected chat changed. Open it again before sending.",
                    ));
                }
                // A plan going on in the background does not change what is open.
                if mode.step().is_none() {
                    book.active_id = id.clone();
                }
            }
            step_notes = plan::mentioned_steps(
                &prompt,
                book.chats
                    .iter()
                    .flat_map(|chat| chat.messages.iter().rev())
                    .flat_map(|message| message.plan.iter().chain(message.earlier_plans.iter().rev())),
            );
            let target = expected_chat.unwrap_or_else(|| book.active_id.clone());
            let chat = book
                .chats
                .iter_mut()
                .find(|chat| chat.id == target)
                .expect("checked chat exists");
            turn.chat_id = chat.id.clone();
            let previous_chat = chat.clone();
            let history = chat.messages.clone();
            chat.messages.push(ChatMessage {
                turn_id: None,
                rating: None,
                checkpoint_revision: checkpoint,
                actor: Some(turn.actor.clone()),
                model_workspace: (model_workspace != workspace).then(|| model_workspace.clone()),
                model_checkpoint_revision: model_checkpoint,
                component_changes: vec![],
                model_changed: None,
                image: all_images.first().cloned(),
                images: if all_images.len() > 1 {
                    all_images.clone()
                } else {
                    vec![]
                },
                role: "user".into(),
                text: prompt.clone(),
                display: attachments
                    .display
                    .as_ref()
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty()),
                references: chips.clone(),
                folders: folders.clone(),
                step_notes: step_notes.clone(),
                steps: vec![],
                state: None,
                error: None,
                saved: None,
                plan: None,
                earlier_plans: vec![],
                plan_step: mode.step().cloned(),
                note: None,
                compacted: false,
                planning,
            });
            if history.is_empty() {
                chat.title = chat_title(&chat.messages);
                chat.origin = attachments.origin;
            }
            chat.updated_at = now();
            state.active.insert(id.clone(), id.clone());
            state.turns.insert(id.clone(), turn.clone());
            (history, previous_chat)
        };
        if let Err(error) = self.persist_conversation(&workspace).await {
            let mut state = self.inner.state.lock().unwrap();
            state.active.remove(&id);
            state.turns.remove(&id);
            if let Some(chat) = state.chat_mut(&workspace, &turn.chat_id) {
                *chat = previous_chat;
            }
            return Err(error);
        }
        self.emit(&turn, "turn_started", None);
        // Requirement face chips already carry fitted ids, model/part and
        // their position in the user's clause. Keep the attachments in
        // history and skip the source/geometry inspection before drafting.
        let faces_resolved = attachments.origin == ChatOrigin::Requirement
            && attachments.display.as_ref().is_some_and(|text| {
                let count = cadpad_core::requirements::bind::parse_chips(text)
                    .into_iter()
                    .filter(|chip| chip.face.is_some())
                    .count();
                count >= attachments.references.len()
                    && attachments.references.iter().all(|reference| {
                        reference.fill_entities.is_empty()
                            && reference.entity.entity_id.starts_with("face:")
                    })
            });
        let (entities, chips) = if faces_resolved {
            (vec![], vec![])
        } else {
            (attachments.references, chips)
        };
        let pending = PendingReferences {
            project: workspace.clone(),
            folders,
            steps: step_notes,
            workspace: model_workspace,
            entities,
            chips,
            images: all_images,
        };
        // A step's prompt already carries the results of the earlier ones.
        let history = if mode.step().is_some() {
            history
                .into_iter()
                .filter(|message| message.plan_step.is_none())
                .collect()
        } else {
            history
        };
        Ok(Prepared {
            turn,
            prompt: sent.unwrap_or(prompt),
            history,
            settings,
            pending,
        })
    }
    fn emit(&self, turn: &Turn, kind: &str, delta: Option<String>) {
        let _ = self.inner.events.send(AgentEvent {
            workspace_id: turn.workspace_id.clone(),
            turn_id: turn.id.clone(),
            kind: kind.into(),
            delta,
            turn: if kind == "text_delta" {
                None
            } else {
                Some(turn.clone())
            },
            chat_id: None,
            plan: None,
        });
    }
    fn progress(&self, turn_id: &str, progress: Progress) {
        let mut state = self.inner.state.lock().unwrap();
        let Some(turn) = state.turns.get_mut(turn_id) else {
            return;
        };
        match progress {
            Progress::RoundUsage { round, usage } => {
                turn.rounds = round;
                turn.usage = usage;
            }
            Progress::Text(delta) => {
                let room = 65536usize.saturating_sub(turn.text.len());
                let mut end = delta.len().min(room);
                while !delta.is_char_boundary(end) {
                    end -= 1;
                }
                let delta = delta[..end].to_string();
                if delta.is_empty() {
                    return;
                }
                // Deltas extend the open text step; anything else starts a new
                // segment, separated from the previous one by a blank line.
                let extends =
                    turn.text_open && matches!(turn.steps.last(), Some(Step::Text { .. }));
                if extends {
                    if let Some(Step::Text { text }) = turn.steps.last_mut() {
                        text.push_str(&delta);
                    }
                    turn.text.push_str(&delta);
                    self.emit(turn, "text_delta", Some(delta));
                } else {
                    close_thinking(turn);
                    if !turn.text.is_empty() {
                        turn.text.push_str("\n\n");
                    }
                    turn.text.push_str(&delta);
                    push_step(turn, Step::Text { text: delta });
                    turn.text_open = true;
                    turn.activity = "Writing".into();
                    self.emit(turn, "step", None);
                }
            }
            Progress::TextBreak => {
                turn.text_open = false;
            }
            Progress::Thinking(delta) => {
                if let Some(Step::Thinking { text, done: false }) = turn.steps.last_mut() {
                    if text.len() < MAX_THINKING_BYTES {
                        text.push_str(&delta);
                        self.emit(turn, "thinking_delta", Some(delta));
                    }
                } else {
                    turn.text_open = false;
                    push_step(
                        turn,
                        Step::Thinking {
                            text: delta,
                            done: false,
                        },
                    );
                    turn.activity = "Thinking".into();
                    self.emit(turn, "step", None);
                }
            }
            Progress::ThinkingDone => {
                if close_thinking(turn) {
                    self.emit(turn, "step", None);
                }
            }
            Progress::ToolStarted {
                id,
                name,
                label,
                detail,
            } => {
                turn.tool_calls += 1;
                turn.text_open = false;
                close_thinking(turn);
                let label = label.unwrap_or_else(|| activity(&name));
                turn.activity = label.clone();
                push_step(
                    turn,
                    Step::Tool {
                        id,
                        name,
                        label,
                        detail: detail.filter(|detail| !detail.trim().is_empty()),
                        state: ToolState::Running,
                        error: None,
                        started_at: now(),
                        finished_at: None,
                    },
                );
                self.emit(turn, "tool_started", None);
            }
            Progress::ToolFinished {
                id,
                name,
                error,
                message,
            } => {
                let target = turn.steps.iter_mut().rev().find(|step| {
                    matches!(step, Step::Tool { id: step_id, name: step_name, state: ToolState::Running, .. }
                        if id.is_some() && step_id == &id || id.is_none() && step_name == &name)
                });
                if let Some(Step::Tool {
                    name: step_name,
                    label: step_label,
                    state,
                    error: step_error,
                    finished_at,
                    ..
                }) = target
                {
                    if *step_name == "tool" && name != "tool" {
                        *step_name = name.clone();
                        *step_label = activity(&name);
                    }
                    *state = if error {
                        ToolState::Failed
                    } else {
                        ToolState::Done
                    };
                    *step_error = if error { message } else { None };
                    *finished_at = Some(now());
                }
                turn.activity = if error {
                    format!("Reviewing {} feedback", activity(&name).to_lowercase())
                } else {
                    "Checking the result".into()
                };
                self.emit(turn, "tool_finished", None);
            }
            Progress::Artifact(artifact) => {
                turn.artifacts.push(artifact);
                self.emit(turn, "artifact", None);
            }
        }
    }
    async fn execute(&self, prepared: Prepared) {
        let Prepared {
            turn,
            prompt,
            history,
            settings,
            pending,
        } = prepared;
        let timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let expired = timed_out.clone();
        let deadline_core = self.inner.core.clone();
        let actor = turn.actor.clone();
        let limits = Limits {
            turn_timeout: self.turn_timeout(&settings),
            reply_tokens: self.reply_tokens(&settings),
            ..self.inner.limits.clone()
        };
        let timeout = limits.turn_timeout;
        let activity = OutputClock::new();
        let idle = activity.clone();
        let timer = tokio::spawn(async move {
            idle.idle(timeout).await;
            expired.store(true, std::sync::atomic::Ordering::SeqCst);
            deadline_core.revoke_actor(&actor).await;
        });
        let model_workspace = pending.workspace.clone();
        let opened = runner::OpenedWorkspaces::default();
        let step_end = Arc::new(Mutex::new(runner::StepEnd::default()));
        let result = async {
            self.inner.core.ensure_actor_active(&turn.actor)?;
            let attachment = self.resolve_references(&turn, pending, true).await?;
            let prompt = if settings.backend.is_cli() {
                // A CLI gets text only: its images wait in core, under an id
                // the agent passes to view_attachments (the bridge returns
                // them as image content).
                let images: Vec<String> = if attachment.images.is_empty() {
                    attachment.image.clone().into_iter().collect()
                } else {
                    attachment.images.clone()
                };
                let mut note = attachment.text.clone();
                if !images.is_empty() {
                    let id = self
                        .inner
                        .core
                        .stash_attachments(&model_workspace, images.clone());
                    note.push_str(&cli_attachment_note(&id, images.len()));
                }
                if note.is_empty() {
                    prompt
                } else {
                    format!("{note}\n{prompt}")
                }
            } else {
                prompt
            };
            if settings.backend.is_cli() {
                let bridge = self.inner.bridge.clone().ok_or_else(|| {
                    Error::domain("APP_UNAVAILABLE", "CLI agents need the Cadpad MCP bridge")
                })?;
                let stored = {
                    let state = self.inner.state.lock().unwrap();
                    state
                        .conversations
                        .get(&turn.workspace_id)
                        .and_then(|book| book.chats.iter().find(|chat| chat.id == turn.chat_id))
                        .and_then(|chat| chat.cli_session.clone())
                };
                let saved = stored.clone().filter(|session| {
                    session.backend == settings.backend && cli::valid_session_id(&session.id)
                });
                // A different backend's conversation cannot be resumed. Drop it so
                // switching back replays the stored messages into a new one.
                if stored.is_some() && saved.is_none() {
                    forget_cli_session(self, &turn.workspace_id, &turn.chat_id);
                }
                // The CLI remembers the workspace named in its first turn, and the
                // model tab may have been reopened since. Name this turn's target.
                let target_revision = self
                    .inner
                    .core
                    .get_project(&model_workspace)
                    .await
                    .ok()
                    .and_then(|project| project["revision"].as_str().map(str::to_owned));
                let prompt = format!(
                    "{}{prompt}",
                    cli_target_line(&model_workspace, target_revision.as_deref())
                );
                // A resumed CLI already has the earlier turns. Replaying them
                // would start a second copy of the conversation.
                let replay = cli_turn_prompt(&history, &prompt, false);
                let mut sent = if saved.is_some() {
                    prompt.clone()
                } else {
                    replay.clone()
                };
                let mut session = saved.map(|session| session.id);
                let mut fallback = session.is_some();
                let work_dir = self.inner.root.join("cli-sessions").join(&turn.chat_id);
                let project_directory = self
                    .inner
                    .core
                    .project_directory(&model_workspace)
                    .await
                    .ok();
                let client_name = self.inner.core.register_cli_turn(cadpad_core::actors::CliTurn {
                    actor: turn.actor.clone(),
                    label: format!("Cadpad · {}", settings.backend.label()),
                    workspace: model_workspace.clone(),
                    opened: opened.clone(),
                });
                let captured = Arc::new(Mutex::new(None::<String>));
                let (drive_result, cli_usage) = loop {
                    let launch = cli::spawn(cli::LaunchRequest {
                        backend: settings.backend,
                        bridge: &bridge,
                        workspace_id: &model_workspace,
                        project_directory: project_directory.as_deref(),
                        prompt: &sent,
                        client_name: &client_name,
                        model: &settings.model,
                        session: session.as_deref(),
                        work_dir: Some(&work_dir),
                    })
                    .await?;
                    let service = self.clone();
                    let id = turn.id.clone();
                    let cancel = self.inner.core.actor_signal(&turn.actor);
                    let cli_usage = Arc::new(Mutex::new(TokenUsage::default()));
                    let record_usage = cli_usage.clone();
                    let record_session = captured.clone();
                    let saw_work = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let mark_work = saw_work.clone();
                    let note = activity.clone();
                    let drive_result = cli::drive(launch, settings.backend, cancel, move |event| {
                        let progress = match event {
                            StreamEvent::Session(id) => {
                                *record_session.lock().unwrap() = Some(id);
                                return;
                            }
                            StreamEvent::Text(text) => {
                                if !text.is_empty() {
                                    note.touch();
                                    mark_work.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                Progress::Text(text)
                            }
                            StreamEvent::TextBreak => Progress::TextBreak,
                            StreamEvent::Thinking(text) => {
                                if !text.is_empty() {
                                    note.touch();
                                    mark_work.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                Progress::Thinking(text)
                            }
                            StreamEvent::ThinkingDone => Progress::ThinkingDone,
                            StreamEvent::ToolStarted {
                                id,
                                name,
                                label,
                                detail,
                            } => {
                                note.touch();
                                mark_work.store(true, std::sync::atomic::Ordering::SeqCst);
                                Progress::ToolStarted {
                                    id,
                                    name,
                                    label,
                                    detail,
                                }
                            }
                            StreamEvent::ToolFinished {
                                id,
                                name,
                                error,
                                message,
                            } => {
                                note.touch();
                                Progress::ToolFinished {
                                    id,
                                    name,
                                    error,
                                    message,
                                }
                            }
                            StreamEvent::Usage(usage) => {
                                let mut recorded = record_usage.lock().unwrap();
                                recorded.add(usage);
                                // Kept on the turn too, so a failed or stopped one still counts.
                                Progress::RoundUsage {
                                    round: 1,
                                    usage: *recorded,
                                }
                            }
                            StreamEvent::Context { tokens, window } => {
                                let mut recorded = record_usage.lock().unwrap();
                                if let Some(tokens) = tokens {
                                    recorded.context_tokens = tokens;
                                }
                                if window.is_some() {
                                    recorded.context_window = window;
                                }
                                Progress::RoundUsage {
                                    round: 1,
                                    usage: *recorded,
                                }
                            }
                            StreamEvent::Done => return,
                        };
                        service.progress(&id, progress);
                    })
                    .await;
                    // The provider no longer has the saved conversation and nothing
                    // ran: start a new one from the stored transcript instead.
                    if fallback
                        && !saw_work.load(std::sync::atomic::Ordering::SeqCst)
                        && drive_result
                            .as_ref()
                            .err()
                            .is_some_and(|error| resume_rejected(&error.to_string()))
                    {
                        forget_cli_session(self, &turn.workspace_id, &turn.chat_id);
                        *captured.lock().unwrap() = None;
                        session = None;
                        sent = replay.clone();
                        fallback = false;
                        continue;
                    }
                    break (drive_result, cli_usage);
                };
                let new_session = captured.lock().unwrap().take();
                if let Some(id) = new_session {
                    remember_cli_session(
                        self,
                        &turn.workspace_id,
                        &turn.chat_id,
                        settings.backend,
                        id,
                    );
                }
                drive_result?;
                // Snapshot once. Mutex guards created in struct fields live
                // through the whole statement; locking again for tool_calls
                // would deadlock after the CLI has already finished.
                let completed = self.turn(&turn.id)?;
                let mut usage = *cli_usage.lock().unwrap();
                if usage.is_zero() {
                    usage = TokenUsage::estimate(prompt.len(), completed.text.len());
                }
                Ok(runner::RunOutcome {
                    text: completed.text,
                    rounds: 1,
                    tool_calls: completed.tool_calls,
                    artifacts: vec![],
                    usage,
                })
            } else {
                let key = self
                    .read_credential(
                        &turn,
                        credentials_for(&self.inner.credentials, settings.backend),
                    )
                    .await?
                    .ok_or_else(|| {
                        Error::domain(
                            "LLM_NOT_CONFIGURED",
                            if settings.backend == Backend::CadpadCloud {
                                "Sign in to Cadpad Cloud in Settings".to_string()
                            } else {
                                format!(
                                    "Add your {} key in the agent settings",
                                    settings.backend.label()
                                )
                            },
                        )
                    })?;
                self.inner.core.ensure_actor_active(&turn.actor)?;
                let provider = self.inner.factory.create(&settings, key)?;
                let service = self.clone();
                let id = turn.id.clone();
                let emit: EmitProgress = Arc::new(move |progress| service.progress(&id, progress));
                let outcome = runner::run(
                    self.inner.core.clone(),
                    runner::RunInput {
                        workspace: model_workspace.clone(),
                        actor: turn.actor.clone(),
                        conversation_id: turn.chat_id.clone(),
                        turn_id: turn.id.clone(),
                        prompt,
                        history,
                        attachment,
                        opened: opened.clone(),
                        mode: turn.mode.clone(),
                        submit_plan: self.plan_submitter(&turn, &model_workspace).await,
                        step_end: step_end.clone(),
                    },
                    provider.clone(),
                    limits,
                    emit,
                    activity.clone(),
                )
                .await;
                provider.finish_turn().await;
                outcome
            }
        }
        .await;
        timer.abort();
        let result = if timed_out.load(std::sync::atomic::Ordering::SeqCst) {
            Err(Error::domain(
                "AGENT_LIMIT",
                "Agent turn reached its time limit; pending work was cancelled",
            ))
        } else {
            result
        };
        // A rejected Cadpad Cloud key cannot be retried; clear it so the next
        // turn prompts for browser sign-in instead of failing the same way.
        let result = match result {
            Err(error)
                if settings.backend == Backend::CadpadCloud
                    && error.code() == "LLM_AUTHENTICATION_FAILED" =>
            {
                let credentials = credentials_for(&self.inner.credentials, settings.backend);
                let _ = tokio::task::spawn_blocking(move || credentials.delete()).await;
                Err(Error::domain(
                    "LLM_NOT_CONFIGURED",
                    crate::cloud::SESSION_EXPIRED_MESSAGE,
                ))
            }
            other => other,
        };
        self.inner.core.revoke_actor(&turn.actor).await;
        // No terminal cancellation state before all owned native jobs stop.
        loop {
            let jobs = self.inner.core.actor_jobs(&turn.actor).await;
            if jobs
                .iter()
                .all(|(_, job)| !matches!(job.state, JobState::Queued | JobState::Running))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Recorded however the turn ended: a failed turn may have saved a
        // component before it stopped.
        let admitted = opened.lock().unwrap().clone();
        let mut component_changes = Vec::new();
        for (workspace, since) in admitted {
            if let Some(change) = self
                .inner
                .core
                .component_change(&workspace, &turn.actor, &since)
                .await
            {
                component_changes.push(change);
            }
        }
        component_changes.sort_by(|a, b| a.path.cmp(&b.path));
        let mut saved = component_changes.iter().map(saved_line).collect::<Vec<_>>();
        let model_changed = self
            .inner
            .core
            .changed_by(&model_workspace, &turn.actor)
            .await
            .ok();
        if model_changed != Some(false) {
            saved.extend(self.open_model_change(&turn, &model_workspace).await);
        }
        let revision = if turn.mode.step().is_some() {
            self.revision(&model_workspace).await
        } else {
            None
        };
        let finished = {
            let mut state = self.inner.state.lock().unwrap();
            let stored = state.turns.get_mut(&turn.id).unwrap();
            let cancelling = stored.state == TurnState::Cancelling;
            match result {
                Ok(outcome) if !cancelling => {
                    stored.state = TurnState::Succeeded;
                    stored.text = outcome.text;
                    stored.rounds = outcome.rounds;
                    stored.tool_calls = outcome.tool_calls;
                    stored.artifacts = outcome.artifacts;
                    stored.usage = outcome.usage;
                    stored.activity = "Finished".into();
                }
                Ok(_) => {
                    stored.state = TurnState::Cancelled;
                    stored.activity = "Stopped".into();
                }
                Err(error) => {
                    stored.state = if cancelling || error.code() == "CANCELLED" {
                        TurnState::Cancelled
                    } else {
                        TurnState::Failed
                    };
                    let mut value = error_value(&error);
                    if stored.state == TurnState::Failed
                        && let Some(message) = value["message"].as_str()
                    {
                        value["message"] =
                            json!(with_saved_state(
                            message,
                            error.code(),
                            !saved.is_empty(),
                            turn.mode.step().is_some(),
                        ));
                    }
                    stored.error = Some(value);
                    stored.activity = if stored.state == TurnState::Cancelled {
                        "Stopped"
                    } else {
                        "Needs attention"
                    }
                    .into();
                }
            }
            // Nothing is still running once the turn is terminal.
            close_thinking(stored);
            stored.text = runner::strip_records(&stored.text);
            for step in &mut stored.steps {
                if let Step::Text { text } = step {
                    *text = runner::strip_records(text);
                }
            }
            for step in &mut stored.steps {
                if let Step::Tool {
                    state, finished_at, ..
                } = step
                    && *state == ToolState::Running
                {
                    *state = ToolState::Failed;
                    finished_at.get_or_insert_with(now);
                }
            }
            let last_text = match stored.steps.last() {
                Some(Step::Text { text }) => text.as_str(),
                _ => "",
            };
            stored.usage.finish_turn(&stored.text, last_text);
            let finished = stored.clone();
            let chat = state
                .conversations
                .get_mut(&turn.workspace_id)
                .unwrap()
                .chats
                .iter_mut()
                .find(|chat| chat.id == turn.chat_id)
                .expect("turn chat exists");
            chat.updated_at = now();
            chat.usage.add(finished.usage);
            chat.last_turn = Some(finished.clone());
            let messages = &mut chat.messages;
            if let Some(message) = messages
                .iter_mut()
                .rev()
                .find(|message| message.actor.as_deref() == Some(turn.actor.as_str()))
            {
                message.component_changes = component_changes;
                message.model_changed = model_changed;
            }
            let error = if finished.state == TurnState::Failed {
                Some(finished.error.clone().unwrap_or_else(|| {
                    json!({
                        "code": "AGENT_FAILED",
                        "message": "The agent could not finish this change."
                    })
                }))
            } else {
                None
            };
            let text = if finished.text.is_empty() {
                error
                    .as_ref()
                    .and_then(|error| error["message"].as_str())
                    .unwrap_or("Stopped.")
                    .to_string()
            } else {
                finished.text.clone()
            };
            let compacted = turn.mode == TurnMode::Compact
                && finished.state == TurnState::Succeeded
                && step_end.lock().unwrap().cut_short.is_none();
            let note = {
                let mut end = step_end.lock().unwrap();
                let unfinished =
                    end.cut_short.is_some() || finished.state != TurnState::Succeeded;
                end.note.take().filter(|_| unfinished)
            };
            messages.push(ChatMessage {
                turn_id: Some(finished.id.clone()),
                rating: None,
                checkpoint_revision: None,
                actor: None,
                model_workspace: None,
                model_checkpoint_revision: None,
                component_changes: vec![],
                model_changed: None,
                image: None,
                images: vec![],
                role: "assistant".into(),
                text,
                display: None,
                references: vec![],
                folders: vec![],
                step_notes: vec![],
                steps: history_steps(&finished.steps),
                state: (finished.state != TurnState::Succeeded).then_some(finished.state.clone()),
                error,
                saved: Some(saved.clone()),
                plan: None,
                earlier_plans: vec![],
                plan_step: turn.mode.step().cloned(),
                note,
                compacted,
                planning: false,
            });
            if let Some(step) = turn.mode.step() {
                let end = std::mem::take(&mut *step_end.lock().unwrap());
                plan_runner::settle(&mut state, &finished, step, end, saved, revision);
            } else if turn.mode == TurnMode::Plan {
                // The plan belongs to the reply that presents it.
                let at = messages.len() - 1;
                if let Some(plan) = messages[at - 1].plan.take_if(|plan| {
                    plan.turn_id.as_deref() == Some(finished.id.as_str())
                }) {
                    messages[at].plan = Some(plan);
                }
            }
            finished
        };
        if let Err(error) = self.persist_conversation(&turn.workspace_id).await
            && let Some(stored) = self.inner.state.lock().unwrap().turns.get_mut(&turn.id)
        {
            stored.error = Some(error_value(&error));
        }
        self.inner.state.lock().unwrap().active.remove(&turn.id);
        let finished = self.turn(&finished.id).unwrap_or(finished);
        self.emit(&finished, "turn_finished", None);
    }
    /// What the turn saved in the model it was started on, which is not one of
    /// the component models it opened.
    async fn open_model_change(&self, turn: &Turn, workspace: &str) -> Option<String> {
        let since = {
            let state = self.inner.state.lock().unwrap();
            let chat = state
                .conversations
                .get(&turn.workspace_id)?
                .chats
                .iter()
                .find(|chat| chat.id == turn.chat_id)?;
            let message = chat
                .messages
                .iter()
                .rev()
                .find(|message| message.actor.as_deref() == Some(turn.actor.as_str()))?;
            if message.model_workspace.is_some() {
                message.model_checkpoint_revision.clone()
            } else {
                message.checkpoint_revision.clone()
            }?
        };
        let core = &self.inner.core;
        if let Some(change) = core.component_change(workspace, &turn.actor, &since).await {
            return Some(saved_line(&change));
        }
        // Mesh and STEP models have no document to compare.
        let project = core.get_project(workspace).await.ok()?;
        let current = project["revision"].as_str()?;
        (current != since).then(|| format!("the open model (revision {since} is now {current})"))
    }
    async fn persist_conversation(&self, workspace: &str) -> Result<()> {
        let _guard = self.inner.storage.lock().await;
        let book = self.write_book(workspace).await?;
        self.write_plans(workspace, &book).await;
        Ok(())
    }
    /// Save a project's chats as they now stand. The caller holds `storage`.
    async fn write_book(&self, workspace: &str) -> Result<ChatBook> {
        let book = {
            let mut state = self.inner.state.lock().unwrap();
            state.unsaved_selection.remove(workspace);
            state
                .conversations
                .get(workspace)
                .cloned()
                .unwrap_or_default()
        };
        save_book(&self.inner.root, workspace, book.clone()).await?;
        Ok(book)
    }
    /// Keep a readable copy of each plan in the project folder. The chat holds the
    /// plan itself, so a copy that cannot be written stops nothing.
    async fn write_plans(&self, workspace: &str, book: &ChatBook) {
        let mut newest = Vec::<&plan::Plan>::new();
        for chat in &book.chats {
            for message in chat.messages.iter().rev() {
                if let Some(plan) = &message.plan
                    && !newest.iter().any(|known| known.id == plan.id)
                {
                    newest.push(plan);
                }
            }
        }
        for plan in newest {
            let text = plan::markdown(plan);
            // Only a change is written, so a copy the user deleted stays deleted.
            let known = {
                let mut state = self.inner.state.lock().unwrap();
                match state.plan_files.insert(plan.id.clone(), text.clone()) {
                    Some(old) if old == text => continue,
                    old => old.is_some(),
                }
            };
            let create = known || plan.open() || plan.state == plan::PlanState::Running;
            let id = plan.id.chars().take(8).collect::<String>();
            if let Err(error) = self
                .inner
                .core
                .write_plan_file(workspace, &plan::file_name(plan), &id, text, create)
                .await
            {
                self.inner.state.lock().unwrap().plan_files.remove(&plan.id);
                // A project that was never saved has no folder yet.
                if error.code() != "INVALID_REQUEST" {
                    eprintln!("cadpad: could not write the plan's file: {error}");
                }
            }
        }
    }
    pub async fn stop(&self, id: &str) -> Result<Turn> {
        let turn = {
            let mut state = self.inner.state.lock().unwrap();
            let state = &mut *state;
            let turn = state
                .turns
                .get_mut(id)
                .ok_or_else(|| Error::domain("INVALID_REQUEST", "Unknown agent turn"))?;
            // Stopping a step stops its plan, also when the step just ended.
            if turn.mode.step().is_some()
                && let Some(run) = state.running_plans.get_mut(&turn.chat_id)
            {
                run.stop = true;
            }
            if !matches!(turn.state, TurnState::Running | TurnState::Cancelling) {
                return Ok(turn.clone());
            }
            if matches!(turn.state, TurnState::Running | TurnState::Cancelling) {
                turn.state = TurnState::Cancelling;
                turn.activity = "Stopping…".into();
            }
            turn.clone()
        };
        self.emit(&turn, "turn_cancelling", None);
        self.inner.core.revoke_actor(&turn.actor).await;
        Ok(turn)
    }
}
/// A failed turn keeps what it already saved, so its message says which it was.
fn with_saved_state(message: &str, code: &str, saved: bool, step: bool) -> String {
    let note = if saved && step {
        "Changes saved before that were kept; use Undo step to remove them."
    } else if saved {
        "Changes saved before that were kept; use Revert on your message to undo them."
    } else if code == "AGENT_LIMIT" {
        "No model changes were saved."
    } else {
        return message.to_owned();
    };
    let message = message.trim_end();
    let stop = if message.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!("{message}{stop} {note}")
}
/// The plan a chat's newest message with one carries.
fn newest_plan(messages: &mut [ChatMessage]) -> Option<&mut Plan> {
    messages
        .iter_mut()
        .rev()
        .find_map(|message| message.plan.as_mut())
}
/// A new chat with the messages of `source` before `index`. The provider's
/// conversation is not shared, so the next turn sends the history again.
fn fork_chat(source: &Chat, index: usize) -> Chat {
    let mut messages = source.messages[..index].to_vec();
    // The fork's plans go their own way, so they need their own IDs and files.
    let mut ids = HashMap::<String, String>::new();
    let mut renew = |id: &mut String| {
        *id = ids
            .entry(id.clone())
            .or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone();
    };
    for message in &mut messages {
        for plan in message.plan.iter_mut().chain(&mut message.earlier_plans) {
            renew(&mut plan.id);
        }
        if let Some(step) = &mut message.plan_step {
            renew(&mut step.plan_id);
        }
    }
    if let Some(plan) = newest_plan(&mut messages) {
        plan.recover(PauseReason::Stopped, "The conversation was forked.");
        plan.last_revision = None;
    }
    let mut chat = Chat::default();
    if !messages.is_empty() {
        chat.title = format!("{} (fork)", source.title.trim_end_matches(" (fork)"));
    }
    chat.messages = messages;
    chat
}
/// One file a turn saved, for the note later turns read.
fn saved_line(change: &cadpad_core::native::component::ComponentChange) -> String {
    if change.summary.is_empty() {
        format!("{} (rebuilt; its own document is unchanged)", change.path)
    } else {
        format!("{} ({})", change.path, change.summary.join(", "))
    }
}
/// Name what failed and what had already changed when it did.
/// How long a restore waits for the open model to follow its components.
const FOLLOW_WAIT: Duration = Duration::from_secs(2);
enum Change {
    Revert(cadpad_core::revert::RevertPlan),
    Restore { current: String, before: String },
}
/// One model a restore changes. `hidden` models are not the one in view.
struct PutBack {
    id: String,
    name: String,
    hidden: bool,
    change: Change,
}
/// The models the user was looking at when sending `messages`.
fn open_views(workspace: &str, messages: &[ChatMessage]) -> BTreeSet<String> {
    messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.model_workspace.as_deref().unwrap_or(workspace).to_owned())
        .collect()
}
fn partial_failure(error: Error, verb: &str, name: &str, done: &[String]) -> Error {
    let done = if done.is_empty() {
        "Nothing was changed.".to_owned()
    } else {
        let past = if verb == "revert" {
            "reverted"
        } else {
            "restored"
        };
        format!("Already {past}: {}.", done.join(", "))
    };
    Error::domain(
        error.code(),
        format!("Could not {verb} {name}: {error}. {done}"),
    )
}
/// What a CLI agent is told about the images attached to the message.
fn cli_attachment_note(id: &str, count: usize) -> String {
    format!(
        "The user attached {count} image(s) to the message below. You cannot see them yet: call view_attachments with attachment_id=\"{id}\" first and look at every image before answering.\n"
    )
}
/// The first line of every CLI turn: the workspace and revision this message
/// is about, which overrides any named in earlier turns of a resumed session.
fn cli_target_line(workspace: &str, revision: Option<&str>) -> String {
    let revision = revision
        .map(|revision| format!(", revision={revision}"))
        .unwrap_or_default();
    format!(
        "Cadpad target for this message: workspace_id={workspace}{revision}. This replaces any workspace or revision named in earlier messages; use it for every Cadpad tool call and for the selection below, except on component models you open with open_native_model and earlier versions you open with open_model_version.\n\n"
    )
}
/// Prompt for one CLI turn. `resume` sends only the new message; otherwise the
/// stored conversation is prefixed so a fresh process still has context.
fn cli_turn_prompt(history: &[ChatMessage], prompt: &str, resume: bool) -> String {
    if resume {
        return prompt.to_string();
    }
    let (context, omitted) = runner::resent_history(history);
    let transcript = (omitted > 0)
        .then(|| runner::omitted_note(omitted))
        .into_iter()
        .chain(context.into_iter().map(|message| {
            let text = if message.role == "assistant" {
                runner::strip_records(&message.text)
            } else {
                message.text.clone()
            };
            let note = message
                .outcome_note()
                .map(|note| format!("\n\n{}", runner::record_preface(&[note])))
                .unwrap_or_default();
            format!("{}: {text}{note}", message.role)
        }))
        .collect::<Vec<_>>()
        .join("\n\n");
    if transcript.is_empty() {
        prompt.to_string()
    } else {
        format!(
            "Prior conversation (context only; follow the latest user message):\n{transcript}\n\nLatest user message:\n{prompt}"
        )
    }
}
/// The CLI refused the saved conversation before it did any work.
fn resume_rejected(message: &str) -> bool {
    let lower = message.to_lowercase();
    let about = ["session", "conversation", "thread"]
        .iter()
        .any(|word| lower.contains(word));
    let missing = [
        "not found",
        "no such",
        "unknown",
        "expired",
        "does not exist",
        "couldn't find",
        "could not find",
        "no conversation",
        "invalid",
        "no longer",
    ]
    .iter()
    .any(|word| lower.contains(word));
    about && missing
}
fn remember_cli_session(
    service: &AgentService,
    workspace: &str,
    chat_id: &str,
    backend: Backend,
    id: String,
) {
    if !cli::valid_session_id(&id) {
        return;
    }
    let mut state = service.inner.state.lock().unwrap();
    let Some(chat) = state
        .conversations
        .get_mut(workspace)
        .and_then(|book| book.chats.iter_mut().find(|chat| chat.id == chat_id))
    else {
        return;
    };
    chat.cli_session = Some(CliSession { backend, id });
}
fn forget_cli_session(service: &AgentService, workspace: &str, chat_id: &str) {
    let mut state = service.inner.state.lock().unwrap();
    if let Some(chat) = state
        .conversations
        .get_mut(workspace)
        .and_then(|book| book.chats.iter_mut().find(|chat| chat.id == chat_id))
    {
        chat.cli_session = None;
    }
}
struct PendingReferences {
    /// The chat's project workspace; Explorer folders resolve against its sources.
    project: String,
    folders: Vec<String>,
    steps: Vec<String>,
    workspace: String,
    entities: Vec<AttachedReference>,
    chips: Vec<ChatReference>,
    images: Vec<String>,
}
impl AgentService {
    /// Reads the backend key off the async runtime. A keychain read can block on
    /// a macOS access prompt the user has not seen, so a slow read shows as a
    /// step that points at the prompt, and a stuck one fails with what to do
    /// instead of silently using up the turn's time limit.
    async fn read_credential(
        &self,
        turn: &Turn,
        credentials: Arc<dyn Credentials>,
    ) -> Result<Option<Secret>> {
        let mut read_key = tokio::task::spawn_blocking(move || credentials.get());
        let mut cancelled = self.inner.core.actor_signal(&turn.actor);
        let unavailable = |_| {
            Error::domain(
                "CREDENTIAL_UNAVAILABLE",
                "Could not access the system keychain",
            )
        };
        tokio::select! {
            key = &mut read_key => return key.map_err(unavailable)?,
            _ = cancelled.changed() => return Err(Error::domain("CANCELLED", "Agent stopped while reading its credential")),
            _ = tokio::time::sleep(KEYCHAIN_PROMPT_HINT) => {}
        }
        self.progress(
            &turn.id,
            Progress::ToolStarted {
                id: Some("credentials".into()),
                name: "credentials".into(),
                label: None,
                detail: None,
            },
        );
        let result = tokio::select! {
            key = &mut read_key => key.map_err(unavailable).and_then(|key| key),
            _ = cancelled.changed() => Err(Error::domain("CANCELLED", "Agent stopped while reading its credential")),
            _ = tokio::time::sleep(KEYCHAIN_PROMPT_WAIT) => Err(Error::domain(
                "CREDENTIAL_UNAVAILABLE",
                crate::platform::KEYCHAIN_PROMPT,
            )),
        };
        self.progress(
            &turn.id,
            Progress::ToolFinished {
                id: Some("credentials".into()),
                name: "credentials".into(),
                error: result.is_err(),
                message: result.as_ref().err().map(|error| error.to_string()),
            },
        );
        result
    }
    async fn resolve_references(
        &self,
        turn: &Turn,
        mut pending: PendingReferences,
        image_supported: bool,
    ) -> Result<references::Resolved> {
        let folders = std::mem::take(&mut pending.folders);
        let steps = std::mem::take(&mut pending.steps);
        let project = pending.project.clone();
        let mut resolved = self
            .resolve_geometry(turn, pending, image_supported)
            .await?;
        if !folders.is_empty() {
            let catalog = async {
                let current = self.inner.core.get_project(&project).await?;
                let revision = current["revision"].as_str().unwrap_or_default().to_string();
                self.inner
                    .core
                    .project_source_catalog(&project, &revision, None)
                    .await
            }
            .await;
            resolved.text = format!(
                "{}{}",
                references::folder_context(&folders, catalog),
                resolved.text
            );
        }
        if !steps.is_empty() {
            resolved.text = format!(
                "The user named these plan steps in the message below, as context. Naming a step does not ask you to carry it out.\n{}\n{}",
                steps.join("\n"),
                resolved.text
            );
        }
        Ok(resolved)
    }
    async fn resolve_geometry(
        &self,
        turn: &Turn,
        mut pending: PendingReferences,
        image_supported: bool,
    ) -> Result<references::Resolved> {
        if pending.entities.is_empty() {
            // User-dropped reference images still reach the model when nothing is selected.
            let images = if image_supported {
                pending.images
            } else {
                vec![]
            };
            let image = images.first().cloned();
            return Ok(references::Resolved {
                text: match images.len() {
                    0 => String::new(),
                    1 => "The user attached a reference image to the message below.\n".into(),
                    count => format!(
                        "The user attached {count} reference images to the message below, in order.\n"
                    ),
                },
                image,
                images,
            });
        }
        self.progress(
            &turn.id,
            Progress::ToolStarted {
                id: Some("references".into()),
                name: "references".into(),
                label: None,
                detail: None,
            },
        );
        // Group entities and their chips by target model workspace, preserving first-seen order.
        let mut groups: Vec<(
            String,
            Vec<cadpad_core::tools::Entity>,
            Vec<Vec<cadpad_core::tools::Entity>>,
            Vec<ChatReference>,
        )> = Vec::new();
        for (reference, chip) in pending.entities.into_iter().zip(pending.chips.into_iter()) {
            let ws = reference
                .workspace_id
                .unwrap_or_else(|| pending.workspace.clone());
            if let Some(group) = groups.iter_mut().find(|(id, _, _, _)| id == &ws) {
                group.1.push(reference.entity);
                group.2.push(reference.fill_entities);
                group.3.push(chip);
            } else {
                groups.push((
                    ws,
                    vec![reference.entity],
                    vec![reference.fill_entities],
                    vec![chip],
                ));
            }
        }
        let mut combined_text = String::new();
        let attached_images = if image_supported {
            std::mem::take(&mut pending.images)
        } else {
            vec![]
        };
        let mut group_images = attached_images.clone().into_iter();
        let result: Result<references::Resolved> = async {
            for (ws, entities, fill_entities, chips) in groups {
                let project = self.inner.core.get_project(&ws).await?;
                let pose_version = project["motion"]["pose_version"].as_u64().unwrap_or(0);
                let tools = runner::CoreTools {
                    core: self.inner.core.clone(),
                    workspace: ws.clone(),
                    actor: turn.actor.clone(),
                    opened: Default::default(),
                    planning: false,
                };
                let resolved = references::resolve(
                    &tools,
                    references::Request {
                        workspace: &ws,
                        revision: &entities[0].revision,
                        pose_version,
                        entities: &entities,
                        fill_entities: &fill_entities,
                        chips: &chips,
                        image: group_images.next(),
                        image_supported,
                    },
                )
                .await?;
                combined_text.push_str(&resolved.text);
            }
            Ok(references::Resolved {
                text: combined_text,
                image: attached_images.first().cloned(),
                images: attached_images,
            })
        }
        .await;
        self.progress(
            &turn.id,
            Progress::ToolFinished {
                id: Some("references".into()),
                name: "references".into(),
                error: result.is_err(),
                message: result.as_ref().err().map(|error| error.to_string()),
            },
        );
        result
    }
}
/// A keychain read slower than this is likely waiting on an access prompt.
const KEYCHAIN_PROMPT_HINT: Duration = Duration::from_secs(1);
/// How long a turn waits for the user to answer a keychain prompt.
const KEYCHAIN_PROMPT_WAIT: Duration = Duration::from_secs(120);
const MAX_THINKING_BYTES: usize = 16 * 1024;
const MAX_STEPS: usize = 300;

fn push_step(turn: &mut Turn, step: Step) {
    if turn.steps.len() < MAX_STEPS {
        turn.steps.push(step);
    }
}

/// Marks an open thinking step finished; returns whether one was open.
fn close_thinking(turn: &mut Turn) -> bool {
    match turn.steps.last_mut() {
        Some(Step::Thinking { done, .. }) if !*done => {
            *done = true;
            true
        }
        _ => false,
    }
}

/// Steps saved with a finished message. Thinking is shortened; text and tools
/// are kept so the conversation shows what happened in order.
fn history_steps(steps: &[Step]) -> Vec<Step> {
    steps
        .iter()
        .map(|step| match step {
            Step::Thinking { text, done } if text.len() > 2048 => {
                let mut start = text.len() - 2048;
                while !text.is_char_boundary(start) {
                    start += 1;
                }
                Step::Thinking {
                    text: format!("…{}", &text[start..]),
                    done: *done,
                }
            }
            other => other.clone(),
        })
        .collect()
}

/// Plain-language hint for a tool call, used while it runs and in history.
fn activity(tool: &str) -> String {
    let label = match tool {
        "get_project" => "Reading the project",
        "match_mesh_edge" => "Matching mesh edges to CAD",
        "trace_cad_edge" => "Tracing native CAD edges",
        "trace_mesh_edges" => "Tracing mesh edges",
        "list_feature_faces" => "Listing the part's faces",
        "list_model_versions" => "Reading the model's history",
        "open_model_version" => "Examining an earlier version",
        "trace_part_source" => "Tracing the part to its source",
        "search_source" => "Searching the source",
        "read_source_lines" | "read_source" => "Reading the source",
        "move_file" => "Moving a project file",
        "create_directory" => "Creating a project folder",
        "build" => "Building geometry",
        "get_job" => "Waiting for the build",
        "cancel_job" => "Cancelling a build",
        "inspect" => "Measuring geometry",
        "get_selection" => "Looking at your selection",
        "references" => "Reading your selection",
        plan::SUBMIT => "Writing the plan",
        plan::FINISH => "Recording the step's result",
        "credentials" => crate::platform::KEYCHAIN_STEP,
        "capture_view" => "Looking at the view",
        "check_interference" => "Checking clearances",
        "set_parameter" => "Changing a parameter",
        "export" => "Preparing an export",
        "export_stl" => "Saving STL files",
        "undo" => "Restoring the model",
        "redo" => "Reapplying the model",
        "set_dimensions" => "Showing dimensions",
        "set_annotation" => "Saving a dimension",
        "delete_annotation" => "Removing a dimension",
        "define_mechanism" => "Defining the mechanism",
        "get_motion" => "Reading the mechanism",
        "list_requirements" => "Reading requirements",
        "get_requirement_library" => "Reading the requirement library",
        "get_requirement_schema" => "Reading the requirement schema",
        "compile_requirement" => "Compiling a requirement",
        "save_requirement_draft" => "Saving a requirement draft",
        "run_requirement" | "start_requirement_run" => "Running a requirement",
        "cancel_requirement_run" => "Cancelling a requirement run",
        "list_placements" => "Reading placements",
        "suggest_placements" => "Finding placements",
        "place_model" => "Placing a model",
        "remove_placement" => "Removing a placement",
        "describe_model_faces" => "Reading a model's faces",
        "find_model_face" => "Finding the selected face",
        "list_checks_between_models" => "Checking what can be checked",
        "capture_views" => "Capturing model views",
        "compare_views" => "Comparing before and after",
        "point_out" => "Pointing it out in the model",
        "show_motion" => "Showing how it moves",
        "open_model" => "Opening the model",
        "find_connections" => "Finding how parts are joined",
        "redraw_canvas" => "Redrawing the canvas",
        "view_attachments" => "Viewing the attached images",
        "tool_schema" => "Looking up Cadpad tools",
        "ToolSearch" | "tool_search" | "search_tool" | "search_tools" => "Searching Cadpad tools",
        "use_tool" | "call_tool" => "Running a Cadpad tool",
        "cli:command" => "Running a command",
        "cursor:read" => "Reading a file",
        "cursor:grep" | "cursor:glob" | "cursor:ls" => "Searching files",
        "cursor:edit" | "cursor:write" => "Editing a file",
        "cursor:shell" => "Running a command",
        other => {
            let name = other.rsplit(':').next().unwrap_or(other).replace('_', " ");
            return if name.is_empty() {
                "Working".into()
            } else {
                format!("Using {name}")
            };
        }
    };
    label.into()
}

fn chat_title(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| {
            message
                .display
                .as_ref()
                .unwrap_or(&message.text)
                .split_whitespace()
                .map(|word| if word.starts_with("@step:") { "step" } else { word })
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(72)
                .collect()
        })
        .filter(|title: &String| !title.is_empty())
        .unwrap_or_else(|| "New chat".into())
}
/// The role and text of a message as the chat shows it, or `None` for one it hides.
fn searchable(message: &ChatMessage) -> Option<(String, String)> {
    let text = message.display.as_ref().unwrap_or(&message.text);
    let text = match message.role.as_str() {
        // Cadpad's own "Step 2 of 5: …" prompts are not shown in the plan.
        "user" if message.plan_step.is_some() && step_prompt(text) => return None,
        "user" => shown_tokens(text),
        "assistant" => runner::strip_records(text),
        _ => return None,
    };
    Some((message.role.clone(), text))
}
fn step_prompt(text: &str) -> bool {
    let number = |text: &str| text.trim_start_matches(|c: char| c.is_ascii_digit()).len() < text.len();
    text.strip_prefix("Step ")
        .and_then(|rest| rest.split_once(": "))
        .and_then(|(count, _)| count.split_once(" of "))
        .is_some_and(|(at, of)| number(at) && number(of))
}
/// `@[label](…)` chips read as their label and `@step:…` as "step".
fn shown_tokens(text: &str) -> String {
    let mut shown = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("@[") {
        let body = &rest[start + 2..];
        let Some((label, after)) = body.split_once("](") else {
            break;
        };
        let Some((_, after)) = after.split_once(')') else {
            break;
        };
        shown.push_str(&rest[..start]);
        shown.push_str(label);
        rest = after;
    }
    shown.push_str(rest);
    shown
        .split_whitespace()
        .map(|word| if word.starts_with("@step:") { "step" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}
fn lowercase(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}
/// The byte range in `text` of the first case-insensitive occurrence of `needle`,
/// which is already lowercase. Lowercasing can change byte lengths, so each
/// lowered byte remembers the character it came from.
fn find_folded(text: &str, needle: &str) -> Option<(usize, usize)> {
    let mut lowered = String::new();
    let mut origin = Vec::new();
    for (at, c) in text.char_indices() {
        lowered.extend(c.to_lowercase());
        origin.resize(lowered.len(), (at, at + c.len_utf8()));
    }
    let at = lowered.find(needle)?;
    Some((origin[at].0, origin[at + needle.len() - 1].1))
}
/// About 40 characters before the match and 120 after, cut between words.
fn snippet(text: &str, start: usize, end: usize) -> (String, String, String) {
    let mut before = &text[..start];
    if let Some((at, _)) = before.char_indices().rev().nth(39) {
        if at > 0 {
            let whole_word = before[..at].ends_with(' ');
            before = &before[at..];
            if !whole_word {
                before = before.split_once(' ').map_or(before, |(_, rest)| rest);
            }
        }
    }
    let mut after = &text[end..];
    let mut clipped = false;
    if let Some((at, next)) = after.char_indices().nth(120) {
        after = &after[..at];
        if next != ' ' {
            after = after.rsplit_once(' ').map_or(after, |(rest, _)| rest);
        }
        clipped = true;
    }
    let lead = if before.len() < start { "…" } else { "" };
    let tail = if clipped { "…" } else { "" };
    (
        format!("{lead}{before}"),
        text[start..end].to_owned(),
        format!("{after}{tail}"),
    )
}
/// A chat's id, title and visible messages as (role, text).
type SearchChat = (String, String, Vec<(String, String)>);
fn chat_hits(chats: &[SearchChat], query: &str) -> Vec<Value> {
    let tokens = query.split_whitespace().map(lowercase).collect::<Vec<_>>();
    if tokens.is_empty() {
        return vec![];
    }
    let phrase = tokens.join(" ");
    let matches = |text: &str| {
        let text = lowercase(text);
        tokens.iter().all(|token| text.contains(token))
    };
    chats
        .iter()
        .filter_map(|(id, title, messages)| {
            let found = messages.iter().rev().find_map(|(role, text)| {
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                matches(&text).then_some((role, text))
            });
            let Some((role, text)) = found else {
                return matches(title).then(|| {
                    json!({"chat_id": id, "role": null, "before": null, "match": null, "after": null})
                });
            };
            let (start, end) =
                find_folded(&text, &phrase).or_else(|| find_folded(&text, &tokens[0]))?;
            let (before, matched, after) = snippet(&text, start, end);
            Some(json!({"chat_id": id, "role": role, "before": before, "match": matched, "after": after}))
        })
        .collect()
}
#[cfg(test)]
mod chat_search_tests {
    use super::*;

    #[test]
    fn finds_messages_and_titles_without_scattered_letters() {
        let chat = |id: &str, title: &str, messages: &[&str]| {
            let messages = messages
                .iter()
                .map(|text| ("user".to_owned(), (*text).to_owned()))
                .collect();
            (id.to_owned(), title.to_owned(), messages)
        };
        let long = format!("{}İSTANBUL\n Thread {}", "é ".repeat(60), "ø ".repeat(90));
        let chats = [
            chat("message", "Lid", &[&long, "Unrelated reply"]),
            chat("title", "Thread adapter", &["Make it taller"]),
            chat("scattered", "i THink we should exaggeRatE the C AnD D", &["no"]),
        ];
        let hits = chat_hits(&chats, "  THREAD ");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0]["chat_id"], "message");
        assert_eq!(hits[0]["match"], "Thread");
        let before = hits[0]["before"].as_str().unwrap();
        assert!(before.starts_with("…é") && before.ends_with("İSTANBUL "));
        assert!(hits[0]["after"].as_str().unwrap().ends_with("ø…"));
        assert_eq!(hits[1]["chat_id"], "title");
        assert!(hits[1]["match"].is_null() && hits[1]["role"].is_null());
        assert_eq!(chat_hits(&chats, "i̇stanbul thread")[0]["match"], "İSTANBUL Thread");
        assert_eq!(shown_tokens("cut @[Lid](face:A) like @step:ab12"), "cut Lid like step");
        assert!(step_prompt("Step 2 of 5: Drill") && !step_prompt("Step back: undo"));
    }
}

#[cfg(test)]
mod prose_print_advisory_tests {
    use super::*;
    use crate::provider::{ProviderReply, StopReason};

    struct MockProvider {
        request: std::sync::Mutex<Option<ProviderRequest>>,
        response: String,
    }

    #[async_trait::async_trait]
    impl Provider for MockProvider {
        async fn respond(
            &self,
            request: ProviderRequest,
            _cancel: tokio::sync::watch::Receiver<bool>,
            _emit: crate::provider::EmitText,
            _activity: OutputClock,
        ) -> Result<ProviderReply> {
            *self.request.lock().unwrap() = Some(request);
            Ok(ProviderReply {
                content: vec![Block::Text {
                    text: self.response.clone(),
                }],
                stop: StopReason::EndTurn,
                usage: None,
            })
        }
    }

    #[tokio::test]
    async fn injected_provider_gets_only_exact_prose_and_print_without_tools() {
        let provider = Arc::new(MockProvider {
            request: std::sync::Mutex::new(None),
            response: r#"{"warnings":["The print reverses the requested direction."]}"#.into(),
        });
        let report = prose_print_cross_check(
            provider.clone(),
            "The latch opens outwards.",
            "The latch opens inwards.",
            "draft-hash",
            "requirement=one manifest=two plan=three",
        )
        .await
        .unwrap();
        assert_eq!(
            report.warnings,
            ["The print reverses the requested direction."]
        );
        let request = provider.request.lock().unwrap().clone().unwrap();
        assert!(request.tools.is_empty());
        assert!(request.system.contains("do not approve or reject"));
        let user = request
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(user.contains("The latch opens outwards."));
        assert!(user.contains("The latch opens inwards."));
        assert!(user.contains("draft-hash"));
        assert!(user.contains("requirement=one manifest=two plan=three"));
    }

    #[tokio::test]
    async fn advisory_rejects_malformed_provider_output() {
        let provider = Arc::new(MockProvider {
            request: std::sync::Mutex::new(None),
            response: "not json".into(),
        });
        assert_eq!(
            prose_print_cross_check(provider, "prose", "print", "h", "hashes")
                .await
                .unwrap_err()
                .code(),
            "LLM_PROTOCOL_ERROR"
        );
    }
}

#[cfg(test)]
mod cli_session_tests {
    use super::{cli_target_line, cli_turn_prompt, resume_rejected};
    use crate::runner::ChatMessage;
    use serde_json::json;

    fn message(role: &str, text: &str) -> ChatMessage {
        serde_json::from_value(json!({"role": role, "text": text})).unwrap()
    }

    #[test]
    fn resumed_turn_sends_only_the_new_message() {
        let history = vec![
            message("user", "Make a lid"),
            message("assistant", "Built the lid"),
        ];
        let fresh = cli_turn_prompt(&history, "Add a hinge", false);
        assert!(fresh.contains("Prior conversation"));
        assert!(fresh.contains("user: Make a lid"));
        assert!(fresh.contains("assistant: Built the lid"));
        assert!(fresh.ends_with("Latest user message:\nAdd a hinge"));
        assert_eq!(
            cli_turn_prompt(&history, "Add a hinge", true),
            "Add a hinge"
        );
        assert_eq!(cli_turn_prompt(&[], "Add a hinge", false), "Add a hinge");
    }

    #[test]
    fn a_turn_that_ended_early_tells_the_next_one_what_it_saved() {
        let mut stopped = message("assistant", "Agent stopped after the repair-attempt limit");
        stopped.state = Some(super::TurnState::Failed);
        stopped.saved = Some(vec![
            "screw.cadpad (parameter length 141.0 -> 175.47 mm)".into(),
        ]);
        let history = vec![message("user", "Extend it by 34.47 mm"), stopped.clone()];
        let fresh = cli_turn_prompt(&history, "Now add fasteners", false);
        assert!(fresh.contains("parameter length 141.0 -> 175.47 mm"));
        assert!(fresh.contains("already in the model"));
        stopped.saved = Some(vec![]);
        let note = stopped.outcome_note().unwrap();
        assert!(note.contains("saved no model changes"));
        stopped.saved = None;
        let note = stopped.outcome_note().unwrap();
        assert!(note.contains("check the current model"));
        assert_eq!(message("assistant", "Done").outcome_note(), None);
    }

    #[test]
    fn a_failure_says_whether_model_changes_were_kept() {
        use super::with_saved_state;
        assert_eq!(
            with_saved_state("Agent stopped", "AGENT_LIMIT", false, false),
            "Agent stopped. No model changes were saved."
        );
        assert!(with_saved_state("Offline.", "LLM_UNAVAILABLE", true, false)
            .starts_with("Offline. Changes saved before that were kept"));
        assert_eq!(with_saved_state("Offline", "LLM_UNAVAILABLE", false, false), "Offline");
    }

    #[test]
    fn copied_record_notes_are_dropped_from_replies() {
        use crate::runner::strip_records;
        let copied = "Thinned it.\n\n[Cadpad record: this turn saved a.cadpad (added [x]).]";
        assert_eq!(strip_records(copied), "Thinned it.");
        assert_eq!(strip_records("Kept [a] as is.\n"), "Kept [a] as is.\n");
        let mut reply = message("assistant", copied);
        reply.saved = Some(vec!["a.cadpad (rebuilt)".into()]);
        let fresh = cli_turn_prompt(&[reply], "Next", false);
        assert!(fresh.contains("assistant: Thinned it.\n\nFrom Cadpad, not the user."));
        assert_eq!(fresh.matches("[Cadpad record:").count(), 1);
    }

    #[test]
    fn every_cli_turn_names_its_target_workspace() {
        let history = vec![message("user", "Make C flush with D")];
        let prompt = format!("{}Round E", cli_target_line("ab4e60c3", Some("412e2f9d")));
        let line = "Cadpad target for this message: workspace_id=ab4e60c3, revision=412e2f9d.";
        assert!(cli_turn_prompt(&history, &prompt, true).starts_with(line));
        let replay = cli_turn_prompt(&history, &prompt, false);
        assert!(replay.contains(&format!("Latest user message:\n{line}")));
        assert!(
            cli_target_line("ab4e60c3", None)
                .starts_with("Cadpad target for this message: workspace_id=ab4e60c3. ")
        );
    }

    #[test]
    fn resume_rejection_is_a_missing_conversation() {
        assert!(resume_rejected(
            "LLM_UNAVAILABLE: No conversation found with session ID"
        ));
        assert!(resume_rejected("Codex: session not found"));
        assert!(!resume_rejected("LLM_UNAVAILABLE: Claude quota exceeded"));
        assert!(!resume_rejected("Claude exited with status 1"));
    }
}
