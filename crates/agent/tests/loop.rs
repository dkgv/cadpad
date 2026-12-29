use async_trait::async_trait;
use cadpad_agent::{
    credentials::{Credentials, Secret},
    provider::*,
    runner::Limits,
    service::{AgentService, ProviderFactory, Settings, Turn, TurnState},
};
use cadpad_core::{Core, Result, worker::WorkerConfig};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
#[derive(Default)]
struct MemoryCredentials(Mutex<Option<String>>);
impl Credentials for MemoryCredentials {
    fn get(&self) -> Result<Option<Secret>> {
        self.0.lock().unwrap().clone().map(Secret::new).transpose()
    }
    fn set(&self, key: Secret) -> Result<()> {
        *self.0.lock().unwrap() = Some(key.expose().into());
        Ok(())
    }
    fn delete(&self) -> Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}
struct Factory(Arc<dyn Provider>);
impl ProviderFactory for Factory {
    fn create(&self, _: &Settings, _: Secret) -> Result<Arc<dyn Provider>> {
        Ok(self.0.clone())
    }
}
fn config() -> WorkerConfig {
    if let Some(resources) = std::env::var_os("CADPAD_TEST_PACKAGED_RESOURCES") {
        // The CLI-completion child deliberately supplies a fake CLI on PATH;
        // its parent still runs with an empty PATH.
        if std::env::var_os("CADPAD_CLI_COMPLETION_CHILD").is_none() {
            assert_eq!(
                std::env::var("PATH").unwrap_or_default(),
                "",
                "Packaged agent QA requires empty PATH"
            );
        }
        return cadpad_core::runtime::PackagedRuntime::open(&PathBuf::from(resources))
            .unwrap()
            .worker_config();
    }
    WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests()
}

fn native_config() -> Option<WorkerConfig> {
    WorkerConfig::native().map(|config| config.uncontained_for_trusted_tests())
}
struct Script {
    state: Mutex<(u32, String, String, String, String, String)>,
}
impl Script {
    fn new() -> Self {
        Self {
            state: Mutex::new((
                0,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )),
        }
    }
}
fn last_result(request: &ProviderRequest) -> Value {
    let blocks = &request.messages.last().unwrap().content;
    // Cadpad's own instructions may follow the results.
    blocks
        .iter()
        .rev()
        .find_map(|block| match block {
            Block::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        })
        .unwrap_or_default()
}
/// Text in the newest message, where Cadpad asks for a closing answer.
fn last_text(request: &ProviderRequest) -> String {
    let blocks = &request.messages.last().unwrap().content;
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}
#[async_trait]
impl Provider for Script {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        emit: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut state = self.state.lock().unwrap();
        let (step, ws, base, draft, revision, digest) = &mut *state;
        let result = last_result(&request);
        if *step == 0 {
            let Block::Text { text } = &request.messages[0].content[0] else {
                panic!()
            };
            let context = text
                .strip_prefix("Current authoritative workspace context:\n")
                .unwrap()
                .split("\nSelection:")
                .next()
                .unwrap();
            let context: Value = serde_json::from_str(context).unwrap();
            *ws = context["workspace_id"].as_str().unwrap().into();
            *base = context["revision"].as_str().unwrap().into();
        }
        let call = match *step {
            0 => (
                "edit_native",
                json!({"workspace_id":ws,"revision":base,"edit":{"kind":"batch","edits":[
                    {"kind":"add_parameter","name":"width","parameter":{"value":50,"unit":"mm"}},
                    {"kind":"update_feature","part":"part:body","feature":"feat:base","params":{"size":["width",20,6]}},
                    {"kind":"add_feature","part":"part:body","feature":{"id":"feat:round","kind":"fillet","params":{"radius":500,"edges":"vertical"}}}
                ]}}),
            ),
            1 => {
                *draft = result["draft_id"].as_str().unwrap().into();
                *digest = result["document_digest"].as_str().unwrap().into();
                (
                    "build",
                    json!({"workspace_id":ws,"expected_base_revision":base,"draft_id":draft}),
                )
            }
            2 => {
                assert_eq!(result["observed_job"]["state"], "failed");
                (
                    "edit_native",
                    json!({"workspace_id":ws,"revision":base,"draft_id":draft,"document_digest":digest,
                        "edit":{"kind":"remove_feature","part":"part:body","feature":"feat:round"}}),
                )
            }
            3 => {
                *draft = result["draft_id"].as_str().unwrap().into();
                *digest = result["document_digest"].as_str().unwrap().into();
                (
                    "build",
                    json!({"workspace_id":ws,"expected_base_revision":base,"draft_id":draft}),
                )
            }
            4 => {
                *revision = result["observed_job"]["resulting_revision"]
                    .as_str()
                    .unwrap()
                    .into();
                let volume = result["verification"]["entities"][0]["volume"]
                    .as_f64()
                    .unwrap();
                assert!((volume - 6000.0).abs() < 1e-6, "{volume}");
                (
                    "capture_views",
                    json!({"workspace_id":ws,"revision":revision,"pose_version":0,"dimensions":true,"single":true}),
                )
            }
            5 => {
                assert_eq!(result["image"]["mime_type"], "image/png");
                (
                    "set_parameter",
                    json!({"workspace_id":ws,"expected_base_revision":revision,"parameter_id":"width","value":75,"unit":"mm"}),
                )
            }
            6 => {
                *revision = result["observed_job"]["resulting_revision"]
                    .as_str()
                    .unwrap()
                    .into();
                let size = result["verification"]["entities"][0]["bounds"]["size"][0]
                    .as_f64()
                    .unwrap();
                assert!((size - 75.0).abs() < 1e-6, "{size}");
                (
                    "export",
                    json!({"workspace_id":ws,"revision":revision,"format":"STEP"}),
                )
            }
            _ => {
                assert_eq!(result["format"], "STEP");
                let text = "Created the plate, repaired the failed build, verified its width is 75 mm, and prepared STEP export.";
                emit(text.into());
                return Ok(ProviderReply {
                    content: vec![Block::Text { text: text.into() }],
                    stop: StopReason::EndTurn,
                    usage: None,
                });
            }
        };
        *step += 1;
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: format!("call-{step}"),
                name: call.0.into(),
                input: call.1,
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}
async fn terminal(service: &AgentService, turn: &Turn) -> Turn {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let current = service.turn(&turn.id).unwrap();
            if !matches!(current.state, TurnState::Running | TurnState::Cancelling) {
                return current;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn builtin_loop_repairs_inspects_captures_refines_exports_and_keeps_credentials_private() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), native).await.unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let other = core.create_workspace("user").await.unwrap();
    let (endpoint, http_server) = policy_server(Arc::new(Script::new())).await;
    let http_provider = Arc::new(
        Anthropic::with_endpoint(
            &endpoint,
            "test-model".into(),
            Secret::new("private-api-key".into()).unwrap(),
        )
        .unwrap(),
    );
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(http_provider)),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let missing = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        service
            .start(missing.clone(), "Unknown workspace".into())
            .await
            .unwrap_err()
            .code(),
        "APP_UNAVAILABLE"
    );
    assert_eq!(
        service.conversation(&missing, None).unwrap()["messages"],
        json!([])
    );
    let mut events = service.subscribe();
    let (token, mut views) = core.attach_view();
    let view_core = core.clone();
    let renderer = tokio::spawn(async move {
        let request = views.recv().await.unwrap();
        view_core.complete_view(&token,&request.id,cadpad_core::views::ViewReply{data:Some(json!({"image":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jA98AAAAASUVORK5CYII=","camera":{"position":[100,100,100],"quaternion":[0,0,0,1],"target":[0,0,0],"zoom":1,"orthographic":true},"revision":request.revision,"pose_version":0,"visible_part_ids":["body"]})),error:None}).unwrap();
    });
    let turn = service
        .start(
            ws.clone(),
            "Create a plate and refine its width to 75 mm, then export STEP".into(),
        )
        .await
        .unwrap();
    core.focus_workspace(&other).await.unwrap();
    let turn = terminal(&service, &turn).await;
    assert_eq!(turn.state, TurnState::Succeeded, "{:?}", turn.error);
    assert_eq!(turn.tool_calls, 7);
    assert_eq!(turn.artifacts.len(), 1);
    renderer.await.unwrap();
    http_server.await.unwrap();
    let exported = &turn.artifacts[0];
    let bytes = core
        .artifact(
            &ws,
            exported["revision"].as_str().unwrap(),
            exported["handle"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(bytes.starts_with(b"ISO-10303-21;"));
    assert_eq!(
        core.get_project(&other).await.unwrap()["model"]["parts"],
        json!([])
    );
    assert_eq!(
        core.get_project(&ws).await.unwrap()["parameters"]["width"]["value"],
        75.0
    );
    let mut streamed = false;
    while let Ok(event) = events.try_recv() {
        // The first chunk of a segment opens a text step; later chunks are deltas.
        if event.kind == "text_delta"
            || event.kind == "step"
                && event.turn.as_ref().is_some_and(|turn| {
                    turn.steps
                        .iter()
                        .any(|step| matches!(step, cadpad_agent::runner::Step::Text { .. }))
                })
        {
            streamed = true;
        }
        assert!(
            !serde_json::to_string(&event)
                .unwrap()
                .contains("private-api-key")
        );
    }
    assert!(streamed);
    for path in [
        temp.path().join("agent/settings.json"),
        temp.path().join(format!("agent/conversations/{ws}.json")),
    ] {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(!text.contains("private-api-key"));
    }
    let saved = service.conversation(&ws, None).unwrap();
    assert_eq!(saved["messages"].as_array().unwrap().len(), 2);
    assert!(
        saved["messages"][1]["text"]
            .as_str()
            .unwrap()
            .contains("75 mm")
    );
}
struct SlowNative {
    state: Mutex<(u32, String, String, String)>,
}
#[async_trait]
impl Provider for SlowNative {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut state = self.state.lock().unwrap();
        let (step, ws, base, draft) = &mut *state;
        let (name, input) = if *step == 0 {
            let Block::Text { text } = &request.messages[0].content[0] else {
                panic!()
            };
            let context: Value = serde_json::from_str(
                text.strip_prefix("Current authoritative workspace context:\n")
                    .unwrap()
                    .split("\nSelection:")
                    .next()
                    .unwrap(),
            )
            .unwrap();
            *ws = context["workspace_id"].as_str().unwrap().into();
            *base = context["revision"].as_str().unwrap().into();
            (
                "edit_native",
                json!({"workspace_id":ws,"revision":base,"edit":{"kind":"add_feature","part":"part:body",
                "feature":{"id":"feat:many","kind":"hole_pattern","params":{
                    "diameter":0.4,"at":[1,1],"columns":30,"rows":30,"spacing_x":1.5,"spacing_y":1.5
                }}}}),
            )
        } else {
            *draft = last_result(&request)["draft_id"].as_str().unwrap().into();
            (
                "build",
                json!({"workspace_id":ws,"expected_base_revision":base,"draft_id":draft}),
            )
        };
        *step += 1;
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: format!("slow-{step}"),
                name: name.into(),
                input,
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}
#[tokio::test]
async fn stop_waits_for_native_termination_and_preserves_the_committed_model() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core_root = temp.path().join("core");
    let core = Core::open(core_root.clone(), native).await.unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let initial = core.get_project(&ws).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let job = core.rebuild(&ws, &initial, "user").await.unwrap();
    let base = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let job = core.get_job(&ws, &job.id).await.unwrap();
            if let Some(revision) = job.resulting_revision {
                break revision;
            }
            assert_ne!(
                job.state,
                cadpad_core::JobState::Failed,
                "{:?}",
                job.diagnostics
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(SlowNative {
            state: Mutex::new((0, String::new(), String::new(), String::new())),
        }))),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service
        .start(ws.clone(), "Exercise cancellation".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let jobs = core.actor_jobs(&turn.actor).await;
            assert!(
                !jobs
                    .iter()
                    .any(|(_, job)| job.state == cadpad_core::JobState::Failed),
                "Native cancellation setup failed: {jobs:?}"
            );
            if jobs
                .iter()
                .any(|(_, job)| job.state == cadpad_core::JobState::Running)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        service.stop(&turn.id).await.unwrap().state,
        TurnState::Cancelling
    );
    let stopped = terminal(&service, &turn).await;
    assert_eq!(stopped.state, TurnState::Cancelled);
    assert!(
        core.actor_jobs(&turn.actor)
            .await
            .iter()
            .all(|(_, job)| !matches!(
                job.state,
                cadpad_core::JobState::Running | cadpad_core::JobState::Queued
            ))
    );
    let project = core.get_project(&ws).await.unwrap();
    assert_eq!(project["revision"], base);
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((volume - 30000.0).abs() < 1e-6, "{volume}");
}

async fn policy_server(policy: Arc<dyn Provider>) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            let mut line = String::new();
            let mut headers = String::new();
            loop {
                line.clear();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            assert!(
                headers
                    .to_lowercase()
                    .contains("x-api-key: private-api-key")
            );
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let messages=body["messages"].as_array().unwrap().iter().map(|message|Message{role:if message["role"]=="assistant"{Role::Assistant}else{Role::User},content:message["content"].as_array().unwrap().iter().map(|block|match block["type"].as_str().unwrap(){
            "text"=>Block::Text{text:block["text"].as_str().unwrap().into()},
            "tool_use"=>Block::ToolUse{id:block["id"].as_str().unwrap().into(),name:block["name"].as_str().unwrap().into(),input:block["input"].clone()},
            "tool_result"=>{let mut result:Value=serde_json::from_str(block["content"][0]["text"].as_str().unwrap()).unwrap();if let Some(image)=block["content"].as_array().unwrap().iter().find(|block|block["type"]=="image"){result["image"]=json!({"mime_type":image["source"]["media_type"],"data":image["source"]["data"]});}Block::ToolResult{tool_use_id:block["tool_use_id"].as_str().unwrap().into(),result,is_error:block["is_error"].as_bool().unwrap()}},
            _=>panic!("Unexpected test block"),
        }).collect()}).collect();
            let (_send, cancel) = watch::channel(false);
            let reply = policy
                .respond(
                    ProviderRequest {
                        system: body["system"].as_str().unwrap().into(),
                        messages,
                        tools: cadpad_core::tools::definitions(),
                        max_tokens: body["max_tokens"].as_u64().unwrap() as u32,
                        conversation_id: None,
                        turn_id: None,
                        hint: None,
                    },
                    cancel,
                    Arc::new(|_| {}),
                    OutputClock::new(),
                )
                .await
                .unwrap();
            let mut events = vec![json!({"type":"message_start","message":{"content":[]}})];
            for (index, block) in reply.content.iter().enumerate() {
                let block = match block {
                    Block::Text { text } => json!({"type":"text","text":text}),
                    Block::ToolUse { id, name, input } => {
                        json!({"type":"tool_use","id":id,"name":name,"input":input})
                    }
                    _ => panic!("Unexpected test block"),
                };
                events.push(
                    json!({"type":"content_block_start","index":index,"content_block":block}),
                );
                events.push(json!({"type":"content_block_stop","index":index}));
            }
            events.push(json!({"type":"message_delta","delta":{"stop_reason":if matches!(reply.stop,StopReason::ToolUse){"tool_use"}else{"end_turn"}}}));
            events.push(json!({"type":"message_stop"}));
            let output = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            let stream = reader.get_mut();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",output.len()).as_bytes()).await.unwrap();
            stream.write_all(output.as_bytes()).await.unwrap();
            if matches!(reply.stop, StopReason::EndTurn) {
                break;
            }
        }
    });
    (format!("http://{address}/v1/messages"), task)
}

struct RepeatedFailure {
    step: Mutex<u32>,
    draft: Mutex<String>,
}
#[async_trait]
impl Provider for RepeatedFailure {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut step = self.step.lock().unwrap();
        let Block::Text { text } = &request.messages[0].content[0] else {
            panic!()
        };
        let context: Value = serde_json::from_str(
            text.strip_prefix("Current authoritative workspace context:\n")
                .unwrap()
                .split("\nSelection:")
                .next()
                .unwrap(),
        )
        .unwrap();
        let input = if *step == 0 {
            json!({"workspace_id":context["workspace_id"],"revision":context["revision"],
                "edit":{"kind":"add_feature","part":"part:body",
                    "feature":{"id":"feat:round","kind":"fillet","params":{"radius":500,"edges":"vertical"}}}})
        } else {
            if *step == 1 {
                *self.draft.lock().unwrap() =
                    last_result(&request)["draft_id"].as_str().unwrap().into();
            }
            json!({"workspace_id":context["workspace_id"],"expected_base_revision":context["revision"],"draft_id":*self.draft.lock().unwrap()})
        };
        let name = if *step == 0 { "edit_native" } else { "build" };
        *step += 1;
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: format!("retry-{step}"),
                name: name.into(),
                input,
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}
#[tokio::test]
async fn repeated_build_failures_stop_at_the_budget_and_history_recovers_without_secrets() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), native).await.unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let original = core.get_project(&ws).await.unwrap()["revision"].clone();
    let credentials = Arc::new(MemoryCredentials::default());
    let factory = Arc::new(Factory(Arc::new(RepeatedFailure {
        step: Mutex::new(0),
        draft: Mutex::new(String::new()),
    })));
    let limits = Limits {
        build_failures: 2,
        ..Limits::default()
    };
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        credentials.clone(),
        factory.clone(),
        limits.clone(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let mut events = service.subscribe();
    let turn = service
        .start(ws.clone(), "Exercise bounded repair".into())
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Failed);
    assert_eq!(finished.error.unwrap()["code"], "AGENT_LIMIT");
    assert_eq!(core.actor_jobs(&turn.actor).await.len(), 2);
    assert_eq!(core.get_project(&ws).await.unwrap()["revision"], original);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if events.recv().await.unwrap().kind == "turn_finished" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let reopened = AgentService::open(
        core,
        temp.path().join("agent"),
        credentials.clone(),
        factory,
        limits,
    )
    .await
    .unwrap();
    let conversation = reopened.conversation(&ws, None).unwrap();
    assert_eq!(conversation["messages"].as_array().unwrap().len(), 2);
    assert!(
        conversation["messages"][1]["text"]
            .as_str()
            .unwrap()
            .contains("repeated failed builds")
    );
    reopened.forget_key().await.unwrap();
    assert!(credentials.get().unwrap().is_none());
}
struct WrongWorkspace {
    target: String,
    step: Mutex<u32>,
}
#[async_trait]
impl Provider for WrongWorkspace {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        emit: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut step = self.step.lock().unwrap();
        *step += 1;
        if *step == 1 {
            Ok(ProviderReply {
                content: vec![Block::ToolUse {
                    id: "wrong-workspace".into(),
                    name: "get_project".into(),
                    input: json!({"workspace_id":self.target}),
                }],
                stop: StopReason::ToolUse,
                usage: None,
            })
        } else {
            assert_eq!(last_result(&request)["code"], "WORKSPACE_MISMATCH");
            let text = "The selected workspace remains unchanged.";
            emit(text.into());
            Ok(ProviderReply {
                content: vec![Block::Text { text: text.into() }],
                stop: StopReason::EndTurn,
                usage: None,
            })
        }
    }
}
#[tokio::test]
async fn workspace_binding_and_tool_budgets_are_enforced_before_execution() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let other = core.create_workspace("user").await.unwrap();
    for (index, budget) in [64, 0].into_iter().enumerate() {
        let credentials = Arc::new(MemoryCredentials::default());
        let limits = Limits {
            tool_calls: budget,
            ..Limits::default()
        };
        let service = AgentService::open(
            core.clone(),
            temp.path().join(format!("agent-{index}")),
            credentials,
            Arc::new(Factory(Arc::new(WrongWorkspace {
                target: other.clone(),
                step: Mutex::new(0),
            }))),
            limits,
        )
        .await
        .unwrap();
        service
            .configure(
                "anthropic_api".into(),
                "test-model".into(),
                Some("private-api-key".into()),
            )
            .await
            .unwrap();
        let turn = service
            .start(ws.clone(), "Stay in this workspace".into())
            .await
            .unwrap();
        let finished = terminal(&service, &turn).await;
        if budget == 0 {
            assert_eq!(finished.state, TurnState::Failed);
            assert_eq!(finished.error.unwrap()["code"], "AGENT_LIMIT");
        } else {
            assert_eq!(finished.state, TurnState::Succeeded);
        }
    }
    assert_eq!(
        core.get_project(&other).await.unwrap()["model"]["parts"],
        json!([])
    );
    assert_eq!(
        core.get_project(&ws).await.unwrap()["model"]["parts"],
        json!([])
    );
}

struct CaptureWait;
#[async_trait]
impl Provider for CaptureWait {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let Block::Text { text } = &request.messages[0].content[0] else {
            panic!()
        };
        let context: Value = serde_json::from_str(
            text.strip_prefix("Current authoritative workspace context:\n")
                .unwrap()
                .split("\nSelection:")
                .next()
                .unwrap(),
        )
        .unwrap();
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: "waiting-capture".into(),
                name: "capture_views".into(),
                input: json!({"workspace_id":context["workspace_id"],"revision":context["revision"],"single":true}),
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}
#[tokio::test]
async fn turn_deadline_revokes_an_inflight_tool_instead_of_waiting_for_its_own_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let (token, mut views) = core.attach_view();
    let limits = Limits {
        turn_timeout: Duration::from_millis(250),
        ..Limits::default()
    };
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(CaptureWait))),
        limits,
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(ws, "Capture a view".into()).await.unwrap();
    let request = views.recv().await.unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(2), terminal(&service, &turn))
        .await
        .unwrap();
    assert_eq!(finished.state, TurnState::Failed);
    assert_eq!(finished.error.unwrap()["code"], "AGENT_LIMIT");
    assert_eq!(
        core.complete_view(
            &token,
            &request.id,
            cadpad_core::views::ViewReply {
                data: Some(json!({})),
                error: None
            }
        )
        .unwrap_err()
        .code(),
        "STALE_ENTITY"
    );
}

struct SteadyOutput {
    thinking: bool,
}
#[async_trait]
impl Provider for SteadyOutput {
    async fn respond(
        &self,
        _: ProviderRequest,
        _: watch::Receiver<bool>,
        emit: EmitText,
        activity: OutputClock,
    ) -> Result<ProviderReply> {
        for _ in 0..8 {
            if self.thinking {
                activity.touch();
            } else {
                emit("still working ".into());
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let text = if self.thinking {
            "Finished after continuous thinking."
        } else {
            "Finished after continuous output."
        };
        emit(text.into());
        Ok(ProviderReply {
            content: vec![Block::Text { text: text.into() }],
            stop: StopReason::EndTurn,
            usage: None,
        })
    }
}
async fn run_steady(thinking: bool) -> Turn {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let workspace = core.create_workspace("user").await.unwrap();
    let limits = Limits {
        turn_timeout: Duration::from_millis(250),
        ..Limits::default()
    };
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(SteadyOutput { thinking }))),
        limits,
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(workspace, "Keep going".into()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), terminal(&service, &turn))
        .await
        .unwrap()
}
#[tokio::test]
async fn text_output_resets_the_turn_limit() {
    let started = std::time::Instant::now();
    let finished = run_steady(false).await;
    assert!(started.elapsed() > Duration::from_millis(250));
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert!(finished.text.contains("Finished after continuous output."));
}
#[tokio::test]
async fn thinking_resets_the_turn_limit() {
    let started = std::time::Instant::now();
    let finished = run_steady(true).await;
    assert!(started.elapsed() > Duration::from_millis(250));
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert!(
        finished
            .text
            .contains("Finished after continuous thinking.")
    );
}

#[tokio::test]
async fn saved_turn_timeout_survives_model_changes_and_overrides_the_default() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let workspace = core.create_workspace("user").await.unwrap();
    let agent_root = temp.path().join("agent");
    let credentials = Arc::new(MemoryCredentials::default());
    let factory = Arc::new(Factory(Arc::new(CaptureWait)));
    let limits = Limits {
        turn_timeout: Duration::from_millis(250),
        ..Limits::default()
    };
    let service = AgentService::open(
        core.clone(),
        agent_root.clone(),
        credentials.clone(),
        factory.clone(),
        limits.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        service.set_turn_timeout(0).await.unwrap_err().code(),
        "INVALID_PARAMETER"
    );
    service.set_turn_timeout(1).await.unwrap();
    let settings = service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    assert_eq!(settings["turn_timeout_minutes"].as_f64(), Some(1.0));
    drop(service);

    let service = AgentService::open(core.clone(), agent_root, credentials, factory, limits)
        .await
        .unwrap();
    let (_token, mut views) = core.attach_view();
    let turn = service
        .start(workspace, "Capture a view".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), views.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(500), terminal(&service, &turn))
            .await
            .is_err()
    );
    service.stop(&turn.id).await.unwrap();
    assert_eq!(terminal(&service, &turn).await.state, TurnState::Cancelled);
}

/// Records the final user message and ends the turn.
struct RecordPrompt(Mutex<Option<Message>>);
#[async_trait]
impl Provider for RecordPrompt {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        *self.0.lock().unwrap() = request.messages.last().cloned();
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: "Noted.".into(),
            }],
            stop: StopReason::EndTurn,
            usage: None,
        })
    }
}
#[tokio::test]
async fn chat_attachments_reject_a_foreign_model_tab_and_folders_outside_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let provider = Arc::new(RecordPrompt(Mutex::new(None)));
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(provider.clone())),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let unrelated = core.create_workspace("user").await.unwrap();
    assert_eq!(
        service
            .start_in_chat_for_model(
                ws.clone(),
                "Wrong model".into(),
                Default::default(),
                None,
                Some(unrelated),
            )
            .await
            .unwrap_err()
            .code(),
        "INVALID_REQUEST"
    );
    assert_eq!(
        service
            .start_with(
                ws.clone(),
                "Tidy".into(),
                cadpad_agent::references::Attachments {
                    folders: vec!["../etc".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .code(),
        "INVALID_REQUEST"
    );
}

struct ChatHistoryProvider(Mutex<Vec<String>>, Option<Arc<tokio::sync::Semaphore>>);
#[async_trait]
impl Provider for ChatHistoryProvider {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let text = request
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let first = {
            let mut requests = self.0.lock().unwrap();
            requests.push(text);
            requests.len() == 1
        };
        if first && let Some(gate) = &self.1 {
            gate.acquire().await.unwrap().forget();
        }
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: "Saved reply".into(),
            }],
            stop: StopReason::EndTurn,
            usage: None,
        })
    }
}
async fn finished_event(
    events: &mut tokio::sync::broadcast::Receiver<cadpad_agent::service::AgentEvent>,
    id: &str,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.kind == "turn_finished" && event.turn_id == id {
                break;
            }
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn saved_chats_isolate_context_resume_and_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let original = core.get_project(&ws).await.unwrap()["revision"].clone();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let provider = Arc::new(ChatHistoryProvider(Mutex::new(vec![]), Some(gate.clone())));
    let credentials = Arc::new(MemoryCredentials::default());
    let factory = Arc::new(Factory(provider.clone()));
    let root = temp.path().join("agent");
    let service = AgentService::open(
        core.clone(),
        root.clone(),
        credentials.clone(),
        factory.clone(),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    assert_eq!(service.conversation(&ws, None).unwrap()["chats"], json!([]));
    let mut events = service.subscribe();
    let first = service
        .start(ws.clone(), "First mechanism discussion".into())
        .await
        .unwrap();
    assert_eq!(
        service
            .change_chat(&ws, "remove", Some(&first.chat_id))
            .await
            .unwrap_err()
            .code(),
        "AGENT_BUSY"
    );
    let fresh = service.change_chat(&ws, "new", None).await.unwrap();
    gate.add_permits(1);
    finished_event(&mut events, &first.id).await;
    let first_id = first.chat_id.clone();
    assert_eq!(fresh["messages"], json!([]));
    assert!(fresh["turn"].is_null());
    assert_eq!(fresh["chats"].as_array().unwrap().len(), 1);
    assert_eq!(
        service.change_chat(&ws, "new", None).await.unwrap()["active_chat_id"],
        fresh["active_chat_id"]
    );
    let second_id = fresh["active_chat_id"].as_str().unwrap().to_string();
    assert_ne!(first_id, second_id);
    assert_eq!(
        service
            .start_in_chat(
                ws.clone(),
                "Stale send".into(),
                Default::default(),
                Some(uuid::Uuid::new_v4().to_string())
            )
            .await
            .unwrap_err()
            .code(),
        "STALE_CHAT"
    );
    let second = service
        .start(ws.clone(), "Second independent discussion".into())
        .await
        .unwrap();
    finished_event(&mut events, &second.id).await;
    let resumed = service
        .change_chat(&ws, "select", Some(&first_id))
        .await
        .unwrap();
    assert_eq!(resumed["messages"][0]["text"], "First mechanism discussion");
    assert_eq!(resumed["turn"]["id"], first.id);
    let continuation = service
        .start(ws.clone(), "Continue this discussion".into())
        .await
        .unwrap();
    finished_event(&mut events, &continuation.id).await;
    let requests = provider.0.lock().unwrap();
    assert!(!requests[1].contains("First mechanism discussion"));
    assert!(requests[2].contains("First mechanism discussion"));
    assert!(!requests[2].contains("Second independent discussion"));
    drop(requests);
    let reopened = AgentService::open(core.clone(), root, credentials, factory, Limits::default())
        .await
        .unwrap();
    let current = reopened.conversation(&ws, None).unwrap();
    assert_eq!(current["active_chat_id"], first_id);
    assert_eq!(current["messages"].as_array().unwrap().len(), 4);
    assert_eq!(current["turn"]["id"], continuation.id);
    let other = core.create_workspace("user").await.unwrap();
    assert!(
        reopened
            .change_chat(&other, "select", Some(&first_id))
            .await
            .is_err()
    );
    assert_eq!(
        reopened
            .change_chat(&ws, "select", Some(&second_id))
            .await
            .unwrap()["messages"][0]["text"],
        "Second independent discussion"
    );
    assert_eq!(
        reopened
            .change_chat(&ws, "select", Some(&first_id))
            .await
            .unwrap()["active_chat_id"],
        first_id
    );
    let removed = reopened
        .change_chat(&ws, "remove", Some(&first_id))
        .await
        .unwrap();
    assert_eq!(removed["active_chat_id"], second_id);
    assert_eq!(
        removed["messages"][0]["text"],
        "Second independent discussion"
    );
    let removed_summaries = removed["chats"].as_array().unwrap();
    assert_eq!(removed_summaries.len(), 2);
    assert!(
        removed_summaries
            .iter()
            .any(|chat| { chat["id"] == first_id && chat["archived"].as_bool() == Some(true) })
    );
    assert!(removed_summaries.iter().any(|chat| {
        chat["id"] == second_id && chat["archived"].as_bool().unwrap_or(false) == false
    }));
    assert!(
        reopened
            .change_chat(&ws, "select", Some(&first_id))
            .await
            .is_err()
    );
    let removed_current = reopened
        .change_chat(&ws, "remove", Some(&second_id))
        .await
        .unwrap();
    assert_eq!(removed_current["messages"], json!([]));
    assert!(
        removed_current["chats"]
            .as_array()
            .unwrap()
            .iter()
            .all(|chat| chat["archived"].as_bool() == Some(true))
    );
    assert_eq!(removed_current["chats"].as_array().unwrap().len(), 2);
    let reloaded = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(provider.clone())),
        Limits::default(),
    )
    .await
    .unwrap();
    let reloaded_chats = reloaded.conversation(&ws, None).unwrap()["chats"].clone();
    assert_eq!(reloaded_chats.as_array().unwrap().len(), 2);
    assert!(
        reloaded_chats
            .as_array()
            .unwrap()
            .iter()
            .all(|chat| chat["archived"].as_bool() == Some(true))
    );
    let restored = reloaded
        .change_chat(&ws, "restore", Some(&first_id))
        .await
        .unwrap();
    assert!(restored["chats"].as_array().unwrap().iter().any(|chat| {
        chat["id"] == first_id && chat["archived"].as_bool().unwrap_or(false) == false
    }));
    assert!(
        restored["chats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| { chat["id"] == second_id && chat["archived"].as_bool() == Some(true) })
    );
    assert_eq!(
        reloaded
            .change_chat(&ws, "select", Some(&first_id))
            .await
            .unwrap()["messages"],
        current["messages"]
    );
    assert_eq!(core.get_project(&ws).await.unwrap()["revision"], original);
}

#[tokio::test]
async fn legacy_chat_migrates_and_failed_chat_save_preserves_selection() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let root = temp.path().join("agent");
    std::fs::create_dir_all(root.join("conversations")).unwrap();
    std::fs::write(root.join("conversations").join(format!("{ws}.json")),serde_json::to_vec(&json!([{"role":"user","text":"Existing project conversation"},{"role":"assistant","text":"Existing answer"}])).unwrap()).unwrap();
    let service = AgentService::open(
        core,
        root.clone(),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(ChatHistoryProvider(
            Mutex::new(vec![]),
            None,
        )))),
        Limits::default(),
    )
    .await
    .unwrap();
    let old = service.conversation(&ws, None).unwrap();
    assert_eq!(old["messages"].as_array().unwrap().len(), 2);
    let id = old["active_chat_id"].as_str().unwrap();
    std::fs::rename(root.join("conversations"), root.join("backup")).unwrap();
    std::fs::write(root.join("conversations"), b"blocked").unwrap();
    assert!(
        service
            .change_chat(&ws, "remove", Some(id))
            .await
            .is_err()
    );
    assert_eq!(
        service.conversation(&ws, None).unwrap()["active_chat_id"],
        id
    );
    std::fs::remove_file(root.join("conversations")).unwrap();
    std::fs::rename(root.join("backup"), root.join("conversations")).unwrap();
    let new = service.change_chat(&ws, "new", None).await.unwrap();
    assert_ne!(new["active_chat_id"], id);
    assert_eq!(
        service.change_chat(&ws, "select", Some(id)).await.unwrap()["messages"],
        old["messages"]
    );
    // Opening a chat replies before it is saved.
    let path = root.join("conversations").join(format!("{ws}.json"));
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if stored["active_id"] == id
                && stored["chats"].as_array().is_some_and(|chats| chats.len() == 2)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the open chat is saved");
}

// Run in a child process so a synchronous mutex deadlock is bounded, and the
// fake CLI's PATH cannot affect other tests or invoke a real subscription.
#[cfg(unix)]
#[test]
fn cli_clarification_finishes_persists_and_accepts_another_message() {
    const FLAG: &str = "CADPAD_CLI_COMPLETION_CHILD";
    if std::env::var_os(FLAG).is_none() {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/usr/bin/which", bin.path().join("which")).unwrap();
        let agent = bin.path().join("cursor-agent");
        std::fs::write(&agent, r#"#!/bin/sh
if [ "$1" = status ]; then echo 'Logged in'; exit 0; fi
printf '%s\n' '{"type":"tool_call","subtype":"started","call_id":"inspect","tool_call":{"mcpToolCall":{"args":{"toolName":"get_project"}}}}' '{"type":"tool_call","subtype":"completed","call_id":"inspect","tool_call":{"mcpToolCall":{"args":{"toolName":"get_project"},"result":{"success":{}}}}}' '{"type":"assistant","message":{"content":[{"type":"text","text":"Which part should receive the load?"}]}}' '{"type":"result","subtype":"success"}'
"#).unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agent_loop::cli_clarification_finishes_persists_and_accepts_another_message",
                "--nocapture",
            ])
            .env(FLAG, "1")
            .env("PATH", bin.path())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("CLI completion blocked instead of releasing the conversation");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(temp.path().join("core"), config())
            .await
            .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let root = temp.path().join("agent");
        let service = AgentService::open_with_bridge(
            core,
            root.clone(),
            Arc::new(MemoryCredentials::default()),
            Arc::new(Factory(Arc::new(Script::new()))),
            Limits::default(),
            Some(cadpad_agent::cli::Bridge {
                mcp_executable: "/usr/bin/true".into(),
                connection_file: "/unused/connection.json".into(),
            }),
        )
        .await
        .unwrap();
        service
            .configure("cursor_cli".into(), "Cursor CLI".into(), None)
            .await
            .unwrap();
        for prompt in ["Test the load", "Apply it to the coupler"] {
            let mut events = service.subscribe();
            let turn = service.start(ws.clone(), prompt.into()).await.unwrap();
            let done = terminal(&service, &turn).await;
            assert_eq!(done.state, TurnState::Succeeded, "{:?}", done.error);
            assert_eq!(done.text, "Which part should receive the load?");
            assert_eq!(done.tool_calls, 1);
            // Completion includes persistence and removal of the busy marker.
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event.turn_id == turn.id && event.kind == "turn_finished" {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        let stored: Value = serde_json::from_slice(
            &std::fs::read(root.join("conversations").join(format!("{ws}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(stored["chats"][0]["messages"].as_array().unwrap().len(), 4);
        assert_eq!(stored["chats"][0]["last_turn"]["state"], "succeeded");
    });
}

struct PartialTextThenFail {
    calls: Mutex<usize>,
}
#[async_trait]
impl Provider for PartialTextThenFail {
    async fn respond(
        &self,
        _request: ProviderRequest,
        _cancelled: tokio::sync::watch::Receiver<bool>,
        stream: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 {
            let text = "I'll inspect the model first.";
            stream(text.into());
            Ok(ProviderReply {
                content: vec![
                    Block::Text { text: text.into() },
                    Block::ToolUse {
                        id: "inspect-1".into(),
                        name: "get_project".into(),
                        input: json!({}),
                    },
                ],
                stop: StopReason::ToolUse,
                usage: None,
            })
        } else {
            Err(cadpad_core::Error::domain(
                "LLM_UNAVAILABLE",
                "Upstream stream stalled",
            ))
        }
    }
}

#[tokio::test]
async fn failed_turn_after_partial_text_preserves_text_state_and_error_in_history() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let credentials = Arc::new(MemoryCredentials::default());
    let factory = Arc::new(Factory(Arc::new(PartialTextThenFail {
        calls: Mutex::new(0),
    })));
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        credentials,
        factory,
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service
        .start(ws.clone(), "Find the cylinder".into())
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Failed);
    let conversation = service.conversation(&ws, None).unwrap();
    let assistant = &conversation["messages"][1];
    assert_eq!(assistant["text"], "I'll inspect the model first.");
    assert_eq!(assistant["state"], "failed");
    assert_eq!(assistant["error"]["code"], "LLM_UNAVAILABLE");
    assert_eq!(assistant["error"]["message"], "Upstream stream stalled");
}

struct MalformedToolThenFinish {
    calls: Mutex<usize>,
}
#[async_trait]
impl Provider for MalformedToolThenFinish {
    async fn respond(
        &self,
        request: ProviderRequest,
        _cancelled: tokio::sync::watch::Receiver<bool>,
        stream: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 {
            assert!(request.tools.iter().any(|t| t.name == "edit_native"));
            assert!(request.tools.iter().any(|t| t.name == "native_schema"));
            assert!(!request.tools.iter().any(|t| t.name == "update_source"));
            assert!(!request.system.contains("cached_shape"));
            assert!(request.tools.iter().any(|t| t.name == "load_tools"));
            return Ok(ProviderReply {
                content: vec![Block::ToolUse {
                    id: "load-1".into(),
                    name: "load_tools".into(),
                    input: json!({"names":["export_stl"]}),
                }],
                stop: StopReason::ToolUse,
                usage: None,
            });
        }
        if *calls == 2 {
            assert_eq!(last_result(&request)["enabled"], json!(["export_stl"]));
            assert!(request.tools.iter().any(|t| t.name == "export_stl"));
            assert!(
                !request
                    .tools
                    .iter()
                    .any(|t| t.name == "compile_requirement")
            );
            stream("Checking native tools...".into());
            Ok(ProviderReply {
                content: vec![Block::ToolUse {
                    id: "bad-1".into(),
                    name: "edit_native".into(),
                    input: json!({"unexpected_field": 123}),
                }],
                stop: StopReason::ToolUse,
                usage: None,
            })
        } else {
            let result = last_result(&request);
            assert!(
                result.get("error").is_some() || result.get("code").is_some(),
                "expected structured tool error, got {result}"
            );
            stream("Recovered from malformed tool call.".into());
            Ok(ProviderReply {
                content: vec![Block::Text {
                    text: "Recovered from malformed tool call.".into(),
                }],
                stop: StopReason::EndTurn,
                usage: None,
            })
        }
    }
}

#[tokio::test]
async fn malformed_tool_calls_and_native_discovery_work_in_the_agent_loop() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let credentials = Arc::new(MemoryCredentials::default());
    let factory = Arc::new(Factory(Arc::new(MalformedToolThenFinish {
        calls: Mutex::new(0),
    })));
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        credentials,
        factory,
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service
        .start(ws.clone(), "Check native tools".into())
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Succeeded);
    let conversation = service.conversation(&ws, None).unwrap();
    assert_eq!(
        conversation["messages"][1]["text"],
        "Recovered from malformed tool call."
    );
}

struct HugeUsage;
#[async_trait]
impl Provider for HugeUsage {
    async fn respond(
        &self,
        _request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: "Done.".into(),
            }],
            stop: StopReason::EndTurn,
            usage: Some(TokenUsage {
                input_tokens: 500_000,
                output_tokens: 1_000,
                ..TokenUsage::default()
            }),
        })
    }
}

#[tokio::test]
async fn k05_token_budget_stops_a_turn_and_preserves_the_last_valid_model() {
    // A tiny cap stops before dispatch. A larger cap still catches an
    // unexpectedly high provider count after dispatch.
    assert_turn_limit(10_000).await;
    assert_turn_limit(100_000).await;
}

async fn assert_turn_limit(token_budget: u64) {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(HugeUsage))),
        Limits {
            token_budget,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(ws, "Tight budget".into()).await.unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Failed);
    let error = finished.error.unwrap();
    assert_eq!(error["code"], "AGENT_LIMIT");
    if token_budget == 10_000 {
        assert_eq!(finished.rounds, 0);
        assert!(finished.usage.is_zero());
        return;
    }
    assert_eq!(finished.rounds, 1);
    assert_eq!(finished.usage.total(), 501_000);
    assert!(
        error["message"].as_str().unwrap().contains("token budget"),
        "{error}"
    );
}

/// Keeps calling tools for as long as it is offered any, or regardless.
struct EndlessTools {
    stubborn: bool,
    calls: std::sync::atomic::AtomicU64,
}
#[async_trait]
impl Provider for EndlessTools {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        assert_eq!(request.tools.is_empty(), call == 3, "round {call}");
        if request.tools.is_empty() && !self.stubborn {
            assert!(last_text(&request).contains("last available round"));
            return Ok(ProviderReply {
                content: vec![Block::Text {
                    text: "Two checks done; one is left.".into(),
                }],
                stop: StopReason::EndTurn,
                usage: None,
            });
        }
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: format!("endless-{call}"),
                name: "get_project".into(),
                input: json!({}),
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}

#[tokio::test]
async fn the_last_round_answers_instead_of_failing_the_turn() {
    for stubborn in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(temp.path().join("core"), config())
            .await
            .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let service = AgentService::open(
            core,
            temp.path().join("agent"),
            Arc::new(MemoryCredentials::default()),
            Arc::new(Factory(Arc::new(EndlessTools {
                stubborn,
                calls: Default::default(),
            }))),
            Limits {
                rounds: 3,
                ..Limits::default()
            },
        )
        .await
        .unwrap();
        service
            .configure(
                "anthropic_api".into(),
                "test-model".into(),
                Some("private-api-key".into()),
            )
            .await
            .unwrap();
        let turn = service
            .start(ws.clone(), "Keep checking".into())
            .await
            .unwrap();
        let finished = terminal(&service, &turn).await;
        if stubborn {
            assert_eq!(finished.state, TurnState::Failed);
            let error = finished.error.unwrap();
            assert_eq!(error["code"], "AGENT_LIMIT");
            assert!(
                error["message"].as_str().unwrap().contains("step limit"),
                "{error}"
            );
        } else {
            assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
            assert_eq!(finished.rounds, 3);
            let conversation = service.conversation(&ws, None).unwrap();
            assert_eq!(
                conversation["messages"][1]["text"],
                "Two checks done; one is left."
            );
        }
    }
}

/// Fails every call; reports once tools are withdrawn unless `stubborn`.
struct RepeatedToolError {
    stubborn: bool,
}
#[async_trait]
impl Provider for RepeatedToolError {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        if request.tools.is_empty() && !self.stubborn {
            assert!(last_text(&request).contains("Too many attempts failed"));
            // Both calls of the last batch have a result; the second never ran.
            assert_eq!(last_result(&request)["code"], "AGENT_LIMIT");
            return Ok(ProviderReply {
                content: vec![Block::Text {
                    text: "The relief is cut; the check is not done.".into(),
                }],
                stop: StopReason::EndTurn,
                usage: None,
            });
        }
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(ProviderReply {
            content: ["a", "b"]
                .map(|part| Block::ToolUse {
                    id: format!("repair-{call}-{part}"),
                    name: "get_project".into(),
                    // CoreTools rejects a workspace other than the turn's target.
                    input: json!({"workspace_id": "other-workspace", "sections": []}),
                })
                .into(),
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}

#[tokio::test]
async fn k05_repair_attempt_limit_stops_a_failing_repair_loop() {
    for stubborn in [false, true] {
        assert_repair_limit(stubborn).await;
    }
}

async fn assert_repair_limit(stubborn: bool) {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(RepeatedToolError { stubborn }))),
        Limits {
            repair_attempts: 3,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(ws.clone(), "Repair loop".into()).await.unwrap();
    let finished = terminal(&service, &turn).await;
    if !stubborn {
        assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
        assert_eq!(
            service.conversation(&ws, None).unwrap()["messages"][1]["text"],
            "The relief is cut; the check is not done."
        );
        return;
    }
    assert_eq!(finished.state, TurnState::Failed);
    let error = finished.error.unwrap();
    assert_eq!(error["code"], "AGENT_LIMIT");
    assert_eq!(
        error["message"],
        "Agent stopped after too many failed attempts. No model changes were saved."
    );
}

/// Mistypes every other lookup, more often than failed attempts are allowed.
struct ClumsyLookups(std::sync::atomic::AtomicU64);
#[async_trait]
impl Provider for ClumsyLookups {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        assert!(!request.tools.is_empty(), "the turn was cut short");
        let call = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let lookup = |part: usize, input: Value| Block::ToolUse {
            id: format!("lookup-{call}-{part}"),
            name: "get_project".into(),
            input,
        };
        let wrong = || json!({"workspace_id": "other-workspace", "sections": []});
        let content = match call {
            // One batch may hold more mistakes than the limit.
            0 => (0..4).map(|part| lookup(part, wrong())).collect(),
            9 => vec![Block::Text {
                text: "Looked around.".into(),
            }],
            _ if call % 2 == 0 => vec![lookup(0, wrong())],
            _ => vec![lookup(0, json!({"sections": []}))],
        };
        Ok(ProviderReply {
            stop: if call == 9 {
                StopReason::EndTurn
            } else {
                StopReason::ToolUse
            },
            content,
            usage: None,
        })
    }
}
#[tokio::test]
async fn lookups_that_recover_do_not_end_the_turn() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(ClumsyLookups(Default::default())))),
        Limits {
            repair_attempts: 3,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service
        .start(ws.clone(), "Look around".into())
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert_eq!(finished.text, "Looked around.");
}

/// Records the reply cap of each request and ends the turn.
struct RecordReplyCap(Mutex<Vec<u32>>);
#[async_trait]
impl Provider for RecordReplyCap {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        self.0.lock().unwrap().push(request.max_tokens);
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: "Done.".into(),
            }],
            stop: StopReason::EndTurn,
            usage: None,
        })
    }
}
#[tokio::test]
async fn saved_reply_cap_reaches_api_provider_requests() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let workspace = core.create_workspace("user").await.unwrap();
    let agent_root = temp.path().join("agent");
    let credentials = Arc::new(MemoryCredentials::default());
    let provider = Arc::new(RecordReplyCap(Mutex::new(vec![])));
    let factory = Arc::new(Factory(provider.clone()));
    let service = AgentService::open(
        core.clone(),
        agent_root.clone(),
        credentials.clone(),
        factory.clone(),
        Limits::default(),
    )
    .await
    .unwrap();
    for tokens in [0, 1023, 200_001] {
        assert_eq!(
            service
                .set_max_reply_tokens(tokens)
                .await
                .unwrap_err()
                .code(),
            "INVALID_PARAMETER"
        );
    }
    service.set_max_reply_tokens(40_000).await.unwrap();
    let settings = service
        .configure(
            "openrouter_api".into(),
            "some/model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    assert_eq!(settings["max_reply_tokens"].as_u64(), Some(40_000));
    drop(service);

    // The cap survives a restart and is sent with each request.
    let service = AgentService::open(
        core.clone(),
        agent_root,
        credentials,
        factory,
        Limits::default(),
    )
    .await
    .unwrap();
    let turn = service.start(workspace, "Hello".into()).await.unwrap();
    assert_eq!(terminal(&service, &turn).await.state, TurnState::Succeeded);
    assert_eq!(*provider.0.lock().unwrap(), vec![40_000]);
}

#[tokio::test]
async fn missing_usage_counts_a_view_as_an_image_instead_of_base64_text() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(ChatHistoryProvider(
            Mutex::new(vec![]),
            None,
        )))),
        Limits {
            token_budget: 50_000,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service
        .start_with(
            ws,
            "Inspect".into(),
            cadpad_agent::references::Attachments {
                image: Some("A".repeat(900_000)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert!((1200..50_000).contains(&finished.usage.input_tokens));
}

/// The server refuses the first request it is offered tools for after `accepted`.
struct ServerBudget {
    accepted: usize,
    calls: std::sync::atomic::AtomicUsize,
}
#[async_trait]
impl Provider for ServerBudget {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if call == self.accepted {
            return Err(cadpad_core::Error::domain("TURN_BUDGET", "Over budget."));
        }
        let content = if call < self.accepted {
            Block::ToolUse {
                id: "read".into(),
                name: "get_project".into(),
                input: json!({}),
            }
        } else {
            assert!(request.tools.is_empty());
            assert!(request.max_tokens <= 8192);
            assert_eq!(last_text(&request).matches("last available round").count(), 1);
            Block::Text {
                text: "One check done.".into(),
            }
        };
        Ok(ProviderReply {
            stop: if matches!(content, Block::Text { .. }) {
                StopReason::EndTurn
            } else {
                StopReason::ToolUse
            },
            content: vec![content],
            usage: None,
        })
    }
}

#[tokio::test]
async fn a_server_budget_refusal_ends_with_an_answer() {
    for accepted in [1, 0] {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(temp.path().join("core"), config())
            .await
            .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let service = AgentService::open(
            core,
            temp.path().join("agent"),
            Arc::new(MemoryCredentials::default()),
            Arc::new(Factory(Arc::new(ServerBudget {
                accepted,
                calls: Default::default(),
            }))),
            Limits::default(),
        )
        .await
        .unwrap();
        service
            .configure(
                "anthropic_api".into(),
                "test-model".into(),
                Some("private-api-key".into()),
            )
            .await
            .unwrap();
        let turn = service.start(ws, "Check it".into()).await.unwrap();
        let finished = terminal(&service, &turn).await;
        if accepted == 1 {
            assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
            assert_eq!(finished.text, "One check done.");
        } else {
            // Nothing happened yet, so there is nothing to report.
            let error = finished.error.unwrap();
            assert_eq!(error["code"], "AGENT_LIMIT");
            let message = error["message"].as_str().unwrap();
            assert!(message.starts_with("Over budget."), "{message}");
        }
    }
}

/// Reads with bulky calls until its rounds are condensed, then answers.
struct LongTurn {
    note: &'static str,
    seen: Arc<Mutex<Vec<String>>>,
}
#[async_trait]
impl Provider for LongTurn {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let mut seen = self.seen.lock().unwrap();
        let last = format!("{:?}", request.messages.last().unwrap());
        let all = format!("{:?}", request.messages);
        // Tools stay offered so the provider's prompt cache still matches.
        assert!(!request.tools.is_empty());
        let (kind, block) = if last.contains("replaced by a note you write now") {
            ("note", Block::Text { text: self.note.into() })
        } else if all.contains("replaced by this note") || seen.len() >= 6 {
            assert!(all.contains("Bend the lever"), "the request stays");
            if all.contains("replaced by this note") {
                assert!(all.contains("The cam stops allow 66 degrees"));
                assert!(all.contains("FAILED"), "failures are recorded exactly");
                assert!(!all.contains("wide-0"), "earlier rounds are gone");
                assert_eq!(request.messages.len(), 4, "the latest exchange stays");
            }
            assert!(!all.contains("replaced by a note you write now"));
            ("answer", Block::Text { text: "Bent.".into() })
        } else {
            let id = format!("wide-{}", seen.len());
            let input = json!({"padding": "x".repeat(90_000)});
            ("read", Block::ToolUse { id, name: "edit_native".into(), input })
        };
        seen.push(kind.into());
        Ok(ProviderReply {
            stop: if kind == "read" {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            },
            content: vec![block],
            usage: None,
        })
    }
}

async fn long_turn(note: &'static str) -> (Turn, Vec<String>) {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(LongTurn {
            note,
            seen: seen.clone(),
        }))),
        Limits {
            repair_attempts: 0,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(ws, "Bend the lever".into()).await.unwrap();
    let finished = terminal(&service, &turn).await;
    let seen = seen.lock().unwrap().clone();
    (finished, seen)
}

#[tokio::test]
async fn a_long_turn_condenses_its_earlier_rounds_once() {
    let (finished, seen) = long_turn("The cam stops allow 66 degrees.").await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert_eq!(finished.text, "Bent.", "the note is not part of the reply");
    assert_eq!(seen.iter().filter(|kind| *kind == "note").count(), 1);
    assert_eq!(seen[seen.len() - 2..], ["note", "answer"], "{seen:?}");
}

#[tokio::test]
async fn a_turn_goes_on_when_its_note_is_empty() {
    let (finished, seen) = long_turn("").await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert_eq!(finished.text, "Bent.");
    assert_eq!(seen.iter().filter(|kind| *kind == "note").count(), 1);
}

/// Answers every message and records what it was sent.
struct Recorder(Arc<Mutex<Vec<ProviderRequest>>>);
#[async_trait]
impl Provider for Recorder {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let mut seen = self.0.lock().unwrap();
        seen.push(request);
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: if seen.len() == 2 {
                    "Goal: a 40 mm lever.".into()
                } else {
                    "Old answer.".into()
                },
            }],
            stop: StopReason::EndTurn,
            usage: None,
        })
    }
}

#[tokio::test]
async fn compacting_a_chat_starts_later_messages_from_the_summary() {
    use cadpad_agent::{plan::TurnMode, references::Attachments};
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(Recorder(seen.clone())))),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let compact = || {
        service.start_in_mode(
            ws.clone(),
            "/compact".into(),
            Attachments::default(),
            None,
            None,
            TurnMode::Compact,
        )
    };
    assert_eq!(compact().await.unwrap_err().code(), "INVALID_REQUEST");
    let first = format!("Old question. {}", "word ".repeat(2000));
    let turn = service.start(ws.clone(), first).await.unwrap();
    let before = terminal(&service, &turn).await.usage.next_message_tokens;
    let turn = compact().await.unwrap();
    let done = terminal(&service, &turn).await;
    assert_eq!(done.text, "Goal: a 40 mm lever.");
    assert!(done.usage.next_message_tokens < before);
    let turn = service.start(ws.clone(), "Go on".into()).await.unwrap();
    terminal(&service, &turn).await;
    let seen = seen.lock().unwrap();
    assert!(seen[1].tools.is_empty());
    let text = |at: usize| format!("{:?}", seen[at].messages);
    assert!(text(1).contains("Old question") && text(1).contains("asked to compact"));
    assert!(text(2).contains("a 40 mm lever") && text(2).contains("Go on"));
    assert!(!text(2).contains("Old question") && !text(2).contains("/compact"));
    // The user still sees the whole chat.
    let chat = service.conversation(&ws, None).unwrap();
    assert_eq!(chat["messages"].as_array().unwrap().len(), 6);
    assert_eq!(chat["messages"][3]["compacted"], true);
}

/// Uses most of the budget on one read, then never gets to finish an answer.
struct CutOffAnswer(&'static str);
#[async_trait]
impl Provider for CutOffAnswer {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let first = !matches!(
            request.messages.last().unwrap().content[0],
            Block::ToolResult { .. }
        );
        // 65k tokens are left: enough for a round, but not for an answer too.
        assert_eq!(
            request.tools.is_empty(),
            !first,
            "{} messages, last {:.300}",
            request.messages.len(),
            format!("{:?}", request.messages.last())
        );
        Ok(ProviderReply {
            content: vec![if first {
                Block::ToolUse {
                    id: "read".into(),
                    name: "get_project".into(),
                    input: json!({}),
                }
            } else {
                Block::Text {
                    text: self.0.into(),
                }
            }],
            stop: if first {
                StopReason::ToolUse
            } else {
                StopReason::MaxTokens
            },
            usage: Some(TokenUsage {
                input_tokens: if first { 935_000 } else { 27_000 },
                output_tokens: if first { 0 } else { 8192 },
                ..Default::default()
            }),
        })
    }
}

#[tokio::test]
async fn a_cut_off_closing_answer_still_ends_the_turn_and_the_next_message_starts() {
    for (said, expected) in [
        ("The lever now", "The lever now\n\nI had to stop here"),
        ("", "I had to stop here"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let core = Core::open(temp.path().join("core"), config())
            .await
            .unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let service = AgentService::open(
            core,
            temp.path().join("agent"),
            Arc::new(MemoryCredentials::default()),
            Arc::new(Factory(Arc::new(CutOffAnswer(said)))),
            Limits::default(),
        )
        .await
        .unwrap();
        service
            .configure(
                "anthropic_api".into(),
                "test-model".into(),
                Some("private-api-key".into()),
            )
            .await
            .unwrap();
        // A long message makes saving the chat slow enough to overlap.
        let long = "x".repeat(60_000);
        let turn = service.start(ws.clone(), long).await.unwrap();
        let finished = loop {
            let current = service.turn(&turn.id).unwrap();
            if !matches!(current.state, TurnState::Running | TurnState::Cancelling) {
                break current;
            }
            tokio::task::yield_now().await;
        };
        // As the message queue does, the moment the end is visible.
        let next = service.start(ws, "Continue".into()).await.unwrap();
        assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
        assert_eq!(finished.rounds, 2);
        assert!(finished.text.starts_with(expected), "{}", finished.text);
        assert!(finished.text.contains("continue"));
        terminal(&service, &next).await;
    }
}

struct NearTurnLimit;

#[async_trait]
impl Provider for NearTurnLimit {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        if request.messages.len() == 2 {
            assert!(!request.tools.is_empty());
            return Ok(ProviderReply {
                content: vec![Block::ToolUse {
                    id: "read".into(),
                    name: "get_project".into(),
                    input: json!({}),
                }],
                stop: StopReason::ToolUse,
                usage: Some(TokenUsage {
                    input_tokens: 110_000,
                    output_tokens: 2000,
                    ..Default::default()
                }),
            });
        }
        assert!(request.tools.is_empty());
        assert!(request.max_tokens <= 8192);
        assert!(last_text(&request).contains("without calling tools"));
        Ok(ProviderReply {
            content: vec![Block::Text {
                text: "No changes made.".into(),
            }],
            stop: StopReason::EndTurn,
            usage: Some(TokenUsage {
                input_tokens: 15_000,
                output_tokens: 100,
                ..Default::default()
            }),
        })
    }
}

/// A project whose assembly links `parts/pin.cadpad`, with the assembly open.
struct LinkedAssembly {
    directory: PathBuf,
    project: String,
    view: String,
}
async fn linked_assembly(core: &Core, root: &std::path::Path) -> LinkedAssembly {
    let directory = root.join("linked");
    std::fs::create_dir_all(directory.join("parts")).unwrap();
    let component = |name: &str| {
        json!({"schema": "cadpad.native/1", "version": 1, "name": name, "units": "mm",
            "parts": [{"id": "part:pin", "name": "pin", "features": [
                {"id": "feat:body", "kind": "box", "params": {"size": [10, 10, 20]}}
            ]}],
            "occurrences": [{"id": "occ:pin", "name": "pin", "part": "part:pin"}]})
    };
    let assembly = json!({"schema": "cadpad.native/1", "version": 1, "name": "Assembly", "units": "mm",
        "parts": [{"id": "part:pin", "name": "pin",
            "link": {"path": "parts/pin.cadpad", "part": "part:pin"}}],
        "occurrences": [{"id": "occ:pin", "name": "pin", "part": "part:pin"}]});
    for (path, document) in [
        ("parts/pin.cadpad", component("Pin")),
        ("parts/other.cadpad", component("Other")),
        ("parts/spare.cadpad", component("Spare")),
        ("assembly.cadpad", assembly),
    ] {
        let document = cadpad_core::native::Document::from_value(document).unwrap();
        cadpad_core::native::project::save(&directory.join(path), &document).unwrap();
    }
    cadpad_core::portable::initialize_folder(&directory, "assembly.cadpad").unwrap();
    let project = core
        .open_project(directory.clone(), "user")
        .await
        .unwrap()
        .workspace_id;
    let view = open_file(core, &project, "assembly.cadpad").await;
    LinkedAssembly {
        directory,
        project,
        view,
    }
}
async fn open_file(core: &Core, project: &str, path: &str) -> String {
    let revision = core.get_project(project).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let (view, job) = core
        .open_project_model(project, &revision, path, "$native", "user")
        .await
        .unwrap();
    let job = core
        .wait_job(&view, &job.id, Duration::from_secs(60), "user")
        .await
        .unwrap();
    assert_eq!(
        job.state,
        cadpad_core::JobState::Succeeded,
        "{:?}",
        job.diagnostics
    );
    view
}
/// Saving follows the job, so wait for the file to hold `height`.
async fn saved_pin_height(directory: &std::path::Path, height: f64) {
    let path = directory.join("parts/pin.cadpad");
    let mut last = Value::Null;
    for _ in 0..200 {
        let document = cadpad_core::native::project::read(&path).unwrap();
        last = document.parts[0].features[0].params["size"].clone();
        if last[2].as_f64() == Some(height) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("pin was not saved with height {height}: {last}");
}

struct EditComponent {
    unrelated: String,
    unopened: String,
    state: Mutex<(u32, Value)>,
}
#[async_trait]
impl Provider for EditComponent {
    async fn respond(
        &self,
        request: ProviderRequest,
        _: watch::Receiver<bool>,
        emit: EmitText,
        _activity: OutputClock,
    ) -> Result<ProviderReply> {
        let question = request.messages.last().unwrap().content.iter().any(
            |block| matches!(block, Block::Text { text } if text.contains("How tall is the pin?")),
        );
        if question {
            return Ok(ProviderReply {
                content: vec![Block::Text {
                    text: "20 mm.".into(),
                }],
                stop: StopReason::EndTurn,
                usage: None,
            });
        }
        let mut state = self.state.lock().unwrap();
        let (step, opened) = &mut *state;
        let result = last_result(&request);
        let call = match *step {
            0 => ("open_native_model", json!({"path":"parts/pin.cadpad"})),
            1 => {
                assert_eq!(
                    result["used_by"]["files"][0]["path"], "assembly.cadpad",
                    "{result}"
                );
                *opened = result.clone();
                (
                    "edit_native",
                    json!({"workspace_id":opened["workspace_id"],"revision":opened["revision"],
                        "document_digest":opened["document_digest"],
                        "edit":{"kind":"update_feature","part":"part:pin","feature":"feat:body",
                            "params":{"size":[10,10,30]}}}),
                )
            }
            2 => (
                "build",
                json!({"workspace_id":opened["workspace_id"],
                    "expected_base_revision":opened["revision"],"draft_id":result["draft_id"]}),
            ),
            3 => {
                assert_eq!(result["observed_job"]["state"], "succeeded", "{result}");
                let volume = result["verification"]["entities"][0]["volume"]
                    .as_f64()
                    .unwrap();
                assert!((volume - 3000.0).abs() < 1e-6, "{volume}");
                ("get_project", json!({"workspace_id":self.unrelated}))
            }
            4 => {
                assert_eq!(result["code"], "WORKSPACE_MISMATCH", "{result}");
                ("get_project", json!({"workspace_id":self.unopened}))
            }
            5 => {
                assert_eq!(result["code"], "WORKSPACE_MISMATCH", "{result}");
                // Opened and left alone, so it is not recorded as changed.
                ("open_native_model", json!({"path":"parts/spare.cadpad"}))
            }
            _ => {
                assert_eq!(result["path"], "parts/spare.cadpad", "{result}");
                let text = "Made the pin 30 mm tall in its own file.";
                emit(text.into());
                return Ok(ProviderReply {
                    content: vec![Block::Text { text: text.into() }],
                    stop: StopReason::EndTurn,
                    usage: None,
                });
            }
        };
        *step += 1;
        Ok(ProviderReply {
            content: vec![Block::ToolUse {
                id: format!("call-{step}"),
                name: call.0.into(),
                input: call.1,
            }],
            stop: StopReason::ToolUse,
            usage: None,
        })
    }
}

#[tokio::test]
async fn turn_edits_an_opened_component_and_can_undo_it() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), native).await.unwrap();
    let assembly = linked_assembly(&core, temp.path()).await;
    let unopened = open_file(&core, &assembly.project, "parts/other.cadpad").await;
    let unrelated = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core.clone(),
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(EditComponent {
            unrelated,
            unopened,
            state: Mutex::new((0, Value::Null)),
        }))),
        Limits::default(),
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let question = service
        .start(assembly.view.clone(), "How tall is the pin?".into())
        .await
        .unwrap();
    let finished = terminal(&service, &question).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    let turn = service
        .start(assembly.view.clone(), "Make the pin 30 mm tall".into())
        .await
        .unwrap();
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    saved_pin_height(&assembly.directory, 30.0).await;

    // The assembly reopened from disk uses the new component geometry.
    let reopened = open_file(&core, &assembly.project, "assembly.cadpad").await;
    let project = core.get_project(&reopened).await.unwrap();
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((volume - 3000.0).abs() < 1e-6, "{volume}");

    let conversation = service.conversation(&assembly.view, None).unwrap();
    let chat = conversation["active_chat_id"].as_str().unwrap();
    let changes = &conversation["messages"][2]["component_changes"];
    assert_eq!(changes.as_array().unwrap().len(), 1, "{changes}");
    assert_eq!(changes[0]["path"], "parts/pin.cadpad");
    assert_ne!(changes[0]["before"], changes[0]["after"]);
    assert_eq!(changes[0]["used_by"]["files"][0]["path"], "assembly.cadpad");
    assert_eq!(changes[0]["summary"], json!(["changed part:pin/feat:body"]));
    // The next turn's history names what this one saved.
    assert_eq!(
        conversation["messages"][3]["saved"],
        json!(["parts/pin.cadpad (changed part:pin/feat:body)"])
    );
    assert_eq!(conversation["messages"][1]["saved"], json!([]));
    // The first turn changed nothing, so the chat offers no review for it.
    assert_eq!(conversation["messages"][0]["model_changed"], false);
    let pin = changes[0]["workspace"].as_str().unwrap();

    // A last message that changed nothing leaves the model alone.
    let question = service
        .start(assembly.view.clone(), "How tall is the pin?".into())
        .await
        .unwrap();
    let finished = terminal(&service, &question).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    let before = core.get_project(pin).await.unwrap()["revision"].clone();
    service.revert_chat(&assembly.view, chat, 4).await.unwrap();
    assert_eq!(core.get_project(pin).await.unwrap()["revision"], before);
    saved_pin_height(&assembly.directory, 30.0).await;
    // The open assembly shows the 30 mm pin, as it does after the turn.
    let volume = async |id: &str| {
        let project = core.get_project(id).await.unwrap();
        project["model"]["parts"][0]["volume"].as_f64().unwrap()
    };
    let job = core.follow_components(&assembly.view, &[]).await.unwrap();
    core.wait_job(&assembly.view, &job.unwrap().id, Duration::from_secs(60), "user")
        .await
        .unwrap();
    assert!((volume(&assembly.view).await - 3000.0).abs() < 1e-6);
    // The pin's earlier display files are gone, as after a cleanup.
    let earlier = temp
        .path()
        .join("core/artifacts")
        .join(pin)
        .join(changes[0]["before"].as_str().unwrap());
    let _ = std::fs::remove_dir_all(&earlier);
    // The question changed nothing itself, but undoing from it on also undoes
    // the later message's change. Neither model needs any geometry work.
    service.revert_chat(&assembly.view, chat, 0).await.unwrap();
    saved_pin_height(&assembly.directory, 20.0).await;
    for id in [pin, assembly.view.as_str()] {
        let project = core.get_project(id).await.unwrap();
        let job = project["activity"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(job["state"], "succeeded", "{job}");
        let job = core
            .get_job(id, job["id"].as_str().unwrap())
            .await
            .unwrap();
        assert_eq!(job.diagnostics["logs"], "__source_skipped__\n", "{id}");
        assert!((volume(id).await - 2000.0).abs() < 1e-6);
    }
    // Showing the pin again regenerates its display.
    let project = core.get_project(pin).await.unwrap();
    assert_eq!(project["display_error"]["code"], "DISPLAY_CACHE_MISSING", "{project}");
    let repair = json!({"workspace_id":pin,"revision":project["revision"]});
    let job = core
        .repair_display("user", serde_json::from_value(repair).unwrap())
        .await
        .unwrap();
    let job = core
        .wait_job(pin, &job.id, Duration::from_secs(60), "user")
        .await
        .unwrap();
    assert_eq!(job.state, cadpad_core::JobState::Succeeded, "{:?}", job.diagnostics);
    assert!(core.get_project(pin).await.unwrap()["display_error"].is_null());

    // A later edit of the same value: reverting conflicts and changes nothing,
    // restoring everything puts the component file back.
    let current = core.get_project(pin).await.unwrap();
    let edit = serde_json::from_value(json!({"kind":"update_feature","part":"part:pin",
        "feature":"feat:body","params":{"size":[10,10,40]}}))
    .unwrap();
    let (_, _, job) = core
        .edit_native(
            pin,
            current["revision"].as_str().unwrap(),
            None,
            edit,
            true,
            "user",
        )
        .await
        .unwrap();
    core.wait_job(pin, &job.unwrap().id, Duration::from_secs(60), "user")
        .await
        .unwrap();
    saved_pin_height(&assembly.directory, 40.0).await;
    let error = service
        .revert_chat(&assembly.view, chat, 0)
        .await
        .unwrap_err();
    assert_eq!(error.code(), "REVERT_CONFLICT", "{error}");
    assert!(error.to_string().contains("parts/pin.cadpad"), "{error}");
    saved_pin_height(&assembly.directory, 40.0).await;
    let view = core.get_project(&assembly.view).await.unwrap();
    service
        .restore_chat(
            &assembly.view,
            chat,
            0,
            &assembly.view,
            view["revision"].as_str().unwrap(),
            None,
        )
        .await
        .unwrap();
    saved_pin_height(&assembly.directory, 20.0).await;
}

#[tokio::test]
async fn selection_on_an_assembly_names_the_component_file_and_feature() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), native).await.unwrap();
    let assembly = linked_assembly(&core, temp.path()).await;
    let project = core.get_project(&assembly.view).await.unwrap();
    let revision = project["revision"].as_str().unwrap();
    let face = project["model"]["parts"][0]["features"]["feat:body/top"][0]
        .as_str()
        .unwrap();
    let tools = cadpad_agent::runner::CoreTools {
        core: core.clone(),
        workspace: assembly.view.clone(),
        actor: "user".into(),
        opened: Default::default(),
        planning: false,
    };
    for (entity_id, has_feature) in [(face, true), ("part:0", false)] {
        let entities = [cadpad_core::tools::Entity {
            revision: revision.into(),
            instance_id: "pin".into(),
            entity_id: entity_id.into(),
        }];
        let chips = cadpad_agent::references::summarize(&project, &entities).unwrap();
        let resolved = cadpad_agent::references::resolve(
            &tools,
            cadpad_agent::references::Request {
                workspace: &assembly.view,
                revision,
                pose_version: project["motion"]["pose_version"].as_u64().unwrap_or(0),
                entities: &entities,
                fill_entities: &[],
                chips: &chips,
                image: None,
                image_supported: false,
            },
        )
        .await
        .unwrap();
        let text = resolved.text;
        assert!(text.contains("\"path\": \"parts/pin.cadpad\""), "{text}");
        assert!(text.contains("\"part\": \"part:pin\""), "{text}");
        assert!(text.contains("open_native_model"), "{text}");
        assert_eq!(
            text.contains("\"feature\": \"feat:body\""),
            has_feature,
            "{text}"
        );
    }
}

#[tokio::test]
async fn agent_reserves_a_tool_free_answer_near_the_turn_limit() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), config())
        .await
        .unwrap();
    let ws = core.create_workspace("user").await.unwrap();
    let service = AgentService::open(
        core,
        temp.path().join("agent"),
        Arc::new(MemoryCredentials::default()),
        Arc::new(Factory(Arc::new(NearTurnLimit))),
        Limits {
            token_budget: 140_000,
            ..Limits::default()
        },
    )
    .await
    .unwrap();
    service
        .configure(
            "anthropic_api".into(),
            "test-model".into(),
            Some("private-api-key".into()),
        )
        .await
        .unwrap();
    let turn = service.start(ws, "Check the project".into()).await.unwrap();
    assert_eq!(turn.usage.turn_budget, Some(140_000));
    let finished = terminal(&service, &turn).await;
    assert_eq!(finished.state, TurnState::Succeeded, "{:?}", finished.error);
    assert_eq!(finished.rounds, 2);
    assert_eq!(finished.text, "No changes made.");
    assert_eq!(finished.usage.total(), 127_100);
    assert_eq!(finished.usage.turn_budget, Some(140_000));
}

#[tokio::test]
async fn cli_model_edits_are_reviewable_by_turn() {
    let Some(native) = native_config() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("core"), native).await.unwrap();
    let assembly = linked_assembly(&core, temp.path()).await;
    let app = cadpad_mcp::AppServer::start(core.clone(), temp.path().join("mcp"))
        .await
        .unwrap();
    let actor = "builtin:edit";
    let opened = cadpad_agent::runner::OpenedWorkspaces::default();
    let name = core.register_cli_turn(cadpad_core::actors::CliTurn {
        actor: actor.into(),
        label: "Cadpad CLI".into(),
        workspace: assembly.view.clone(),
        opened: opened.clone(),
    });
    let client = cadpad_mcp::Client::connect(app.connection_file(), &name)
        .await
        .unwrap();
    let pin = client
        .call(
            "open_native_model",
            json!({
                "workspace_id":assembly.project,"path":"parts/pin.cadpad"
            }),
        )
        .await
        .unwrap();
    let ws = pin["workspace_id"].as_str().unwrap();
    let before = opened.lock().unwrap()[ws].clone();
    assert_eq!(before, pin["revision"]);
    let draft = client
        .call(
            "edit_native",
            json!({
                "workspace_id":ws,"revision":before,"document_digest":pin["document_digest"],
                "edit":{"kind":"update_feature","part":"part:pin","feature":"feat:body",
                    "params":{"size":[10,10,30]}}
            }),
        )
        .await
        .unwrap();
    let result = client.call("build", json!({
        "workspace_id":ws,"expected_base_revision":before,"draft_id":draft["draft_id"],"wait_ms":30000
    })).await.unwrap();
    assert_eq!(result["state"], "succeeded", "{result}");
    core.revoke_actor(actor).await;
    assert!(core.changed_by(ws, actor).await.unwrap());
    let change = core.component_change(ws, actor, &before).await.unwrap();
    assert!(core.open_model_without(ws, &change.after, actor).await.unwrap().is_some());
    assert!(!core.changed_by(ws, "builtin:another").await.unwrap());
    app.shutdown().await;
}
