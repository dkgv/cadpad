//! Plans through the real service, core and native worker, with a scripted model.
use async_trait::async_trait;
use cadpad_agent::{
    credentials::{Credentials, Secret},
    plan::TurnMode,
    provider::*,
    references::Attachments,
    runner::Limits,
    service::{AgentService, PlanAction, ProviderFactory, Settings, TurnState},
};
use cadpad_core::{Core, Result, worker::WorkerConfig};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

struct Key;
impl Credentials for Key {
    fn get(&self) -> Result<Option<Secret>> {
        Secret::new("key".into()).map(Some)
    }
    fn set(&self, _: Secret) -> Result<()> {
        Ok(())
    }
    fn delete(&self) -> Result<()> {
        Ok(())
    }
}
struct Factory(Arc<Scripted>);
impl ProviderFactory for Factory {
    fn create(&self, _: &Settings, _: Secret) -> Result<Arc<dyn Provider>> {
        Ok(self.0.clone())
    }
}

/// What the scripted assistant does in a step's turn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    /// Save a parameter of this name, then report done.
    Save(&'static str),
    /// Report done without saving anything.
    Claim,
    Ask,
    /// Keep working until stopped.
    Hang,
}
#[derive(Default)]
struct Scripted {
    steps: Mutex<VecDeque<Act>>,
    /// The first request of each turn: its text, hint and whether it plans.
    turns: Mutex<Vec<(String, Option<RequestHint>)>>,
    blocked: Mutex<Vec<String>>,
}
fn text_of(block: &Block) -> &str {
    match block {
        Block::Text { text } => text,
        _ => "",
    }
}
fn call(name: &str, input: Value) -> ProviderReply {
    ProviderReply {
        content: vec![Block::ToolUse {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            input,
        }],
        stop: StopReason::ToolUse,
        usage: None,
    }
}
fn say(text: &str) -> ProviderReply {
    ProviderReply {
        content: vec![Block::Text { text: text.into() }],
        stop: StopReason::EndTurn,
        usage: None,
    }
}
#[async_trait]
impl Provider for Scripted {
    async fn respond(
        &self,
        request: ProviderRequest,
        mut cancel: watch::Receiver<bool>,
        _: EmitText,
        _: OutputClock,
    ) -> Result<ProviderReply> {
        let last = request.messages.last().unwrap();
        let result = match last.content.last().unwrap() {
            Block::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        };
        if result.is_none() {
            let prompt = last.content.iter().map(text_of).collect::<String>();
            self.turns.lock().unwrap().push((prompt, request.hint));
        }
        let has = |name: &str| request.tools.iter().any(|tool| tool.name == name);
        if has("submit_plan") {
            assert!(!has("edit_native") && !has("build"));
            return Ok(match result {
                // A tool that was never offered is still refused.
                None => call(
                    "edit_native",
                    json!({"edit":{"kind":"add_parameter","name":"sneaky","parameter":{"value":1,"unit":"mm"}},"build":true}),
                ),
                Some(value) if value["code"].is_string() => {
                    self.blocked
                        .lock()
                        .unwrap()
                        .push(value["code"].as_str().unwrap().into());
                    call(
                        "submit_plan",
                        json!({"goal":"A plate","assumptions":["Steel"],"steps":[
                            {"title":"First","done_when":"a exists"},
                            {"title":"Second","done_when":"b exists"}]}),
                    )
                }
                Some(value) => {
                    assert_eq!(value["saved"], true, "{value}");
                    say("Review the plan.")
                }
            });
        }
        if !has("finish_step") {
            assert!(has("edit_native"));
            return Ok(say("Built it."));
        }
        let context: Value = serde_json::from_str(
            text_of(&request.messages[0].content[0])
                .strip_prefix("Current authoritative workspace context:\n")
                .unwrap()
                .split("\nSelection:")
                .next()
                .unwrap(),
        )
        .unwrap();
        let act = *self.steps.lock().unwrap().front().expect("a scripted step");
        let finish = |outcome: &str, summary: &str| {
            call("finish_step", json!({"outcome":outcome,"summary":summary}))
        };
        let reply = match (act, result) {
            (Act::Hang, _) => {
                let _ = cancel.changed().await;
                return Err(cadpad_core::Error::domain("CANCELLED", "Stopped"));
            }
            (_, Some(value)) if value["recorded"] == true => {
                self.steps.lock().unwrap().pop_front();
                say("Step reported.")
            }
            (Act::Ask, _) => finish("question", "Which side?"),
            (Act::Claim, _) => finish("done", "All good"),
            (Act::Save(name), None) => call(
                "edit_native",
                json!({"revision":context["revision"],"build":true,
                    "edit":{"kind":"add_parameter","name":name,"parameter":{"value":5,"unit":"mm"}}}),
            ),
            (Act::Save(name), Some(value)) => {
                let job = if value["job"].is_object() {
                    &value["job"]
                } else {
                    &value
                };
                match job["state"].as_str() {
                    Some("succeeded") => finish("done", &format!("Added {name}")),
                    Some("queued" | "running") => call("get_job", json!({"job_id":job["id"]})),
                    _ => panic!("{value}"),
                }
            }
        };
        Ok(reply)
    }
}

struct App {
    core: Core,
    service: AgentService,
    model: Arc<Scripted>,
    ws: String,
}
async fn service(core: &Core, root: &Path, model: &Arc<Scripted>) -> AgentService {
    AgentService::open(
        core.clone(),
        root.join("agent"),
        Arc::new(Key),
        Arc::new(Factory(model.clone())),
        Limits::default(),
    )
    .await
    .unwrap()
}
impl App {
    async fn open(root: &Path, steps: &[Act]) -> Self {
        let config = WorkerConfig::native()
            .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
            .uncontained_for_trusted_tests();
        let core = Core::open(root.join("core"), config).await.unwrap();
        let ws = core.create_workspace("user").await.unwrap();
        let model = Arc::new(Scripted::default());
        model.steps.lock().unwrap().extend(steps);
        let service = service(&core, root, &model).await;
        service
            .configure("anthropic_api".into(), "test".into(), Some("key".into()))
            .await
            .unwrap();
        Self {
            core,
            service,
            model,
            ws,
        }
    }
    async fn revision(&self) -> String {
        let project = self.core.get_project(&self.ws).await.unwrap();
        project["revision"].as_str().unwrap().into()
    }
    fn chat(&self) -> Value {
        self.service.conversation(&self.ws, None).unwrap()
    }
    fn plan(&self) -> Value {
        let chat = self.chat();
        let messages = chat["messages"].as_array().unwrap();
        messages
            .iter()
            .rev()
            .map(|message| message["plan"].clone())
            .find(|plan| !plan.is_null())
            .unwrap_or_default()
    }
    async fn send(&self, text: &str, mode: TurnMode) -> cadpad_agent::service::Turn {
        self.service
            .start_in_mode(
                self.ws.clone(),
                text.into(),
                Attachments::default(),
                None,
                None,
                mode,
            )
            .await
            .unwrap()
    }
    async fn draft(&self) -> Value {
        let turn = self.send("Make a plate", TurnMode::Plan).await;
        self.settled().await;
        let turn = self.service.turn(&turn.id).unwrap();
        assert_eq!(turn.state, TurnState::Succeeded, "{:?}", turn.error);
        self.plan()
    }
    /// Wait until neither a turn nor a plan is running.
    async fn settled(&self) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while self.service.has_active_turns() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    async fn act(&self, action: PlanAction) -> Result<Value> {
        let (chat, plan) = (self.chat(), self.plan());
        self.service
            .plan_action(
                &self.ws,
                chat["active_chat_id"].as_str().unwrap(),
                plan["id"].as_str().unwrap(),
                plan["version"].as_u64().unwrap() as u32,
                action,
                None,
            )
            .await
    }
    async fn has_parameter(&self, name: &str) -> bool {
        let project = self.core.get_project(&self.ws).await.unwrap();
        project["parameters"]
            .to_string()
            .contains(&format!("\"{name}\""))
    }
}
fn statuses(plan: &Value) -> Vec<&str> {
    plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["status"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn planning_never_changes_the_model_and_versions_survive_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(temp.path(), &[]).await;
    let before = app.revision().await;
    let plan = app.draft().await;
    assert_eq!(app.revision().await, before);
    assert_eq!(*app.model.blocked.lock().unwrap(), ["PLANNING_READ_ONLY"]);
    assert_eq!(
        (plan["version"].as_u64(), plan["state"].as_str()),
        (Some(1), Some("draft"))
    );

    // Another message in Plan mode revises the plan, and the model sees the current one.
    let step = &plan["steps"][1]["id"].as_str().unwrap()[..8];
    app.send(&format!("Use aluminium for @step:{step}"), TurnMode::Plan)
        .await;
    app.settled().await;
    assert_eq!(app.plan()["version"], 2);
    assert_eq!(app.plan()["id"], plan["id"]);
    assert_eq!(app.revision().await, before);
    let (prompt, hint) = app.model.turns.lock().unwrap().last().unwrap().clone();
    assert!(prompt.contains("current plan") && prompt.contains("Use aluminium"));
    assert!(
        prompt.contains("is step 2 of 2 in the plan"),
        "the named step comes along: {prompt}"
    );
    assert_eq!(
        hint,
        Some(RequestHint {
            kind: "plan",
            retry: false
        })
    );

    // Approval is for one exact version.
    let chat = app.chat()["active_chat_id"].as_str().unwrap().to_owned();
    let id = plan["id"].as_str().unwrap();
    let stale = app
        .service
        .plan_action(&app.ws, &chat, id, 1, PlanAction::Run, None)
        .await;
    assert_eq!(stale.unwrap_err().code(), "STALE_PLAN");

    let reopened = service(&app.core, temp.path(), &app.model).await;
    let app = App {
        service: reopened,
        ..app
    };
    assert_eq!(
        (app.plan()["version"].as_u64(), app.plan()["state"].as_str()),
        (Some(2), Some("draft"))
    );

    // The user's own edit keeps the version it replaces.
    let draft = serde_json::from_value(json!({"title":"Plate","goal":"A thicker plate",
        "steps":[{"title":"First","done_when":"a exists"}]}))
    .unwrap();
    app.service
        .edit_plan(&app.ws, &chat, id, 2, draft)
        .await
        .unwrap();
    let last = app.chat()["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        (&last["plan"]["version"], &last["plan"]["title"]),
        (&json!(3), &json!("Plate"))
    );
    assert_eq!(last["earlier_plans"][0]["version"], 2);
    assert_eq!(last["earlier_plans"][0]["goal"], "A plate");

    // A fork takes the earlier version under its own ID and leaves this chat alone.
    let before = app.chat()["messages"].clone();
    let fork = app
        .service
        .change_chat(&app.ws, "fork:2", Some(&chat))
        .await
        .unwrap();
    assert_ne!(fork["active_chat_id"], json!(chat));
    let copied = fork["messages"].as_array().unwrap();
    assert_eq!(copied.len(), 2);
    assert_eq!(copied[0]["text"], before[0]["text"]);
    assert_eq!(copied[1]["plan"]["version"], 1);
    assert_ne!(copied[1]["plan"]["id"], before[1]["plan"]["id"]);
    assert!(
        app.service
            .change_chat(&app.ws, "fork:1", Some(&chat))
            .await
            .is_err(),
        "Only a user message can be forked from"
    );
    let source = app
        .service
        .change_chat(&app.ws, "select", Some(&chat))
        .await
        .unwrap();
    assert_eq!(source["messages"], before);

    // Rewinding to the revision request restores the version before it.
    app.service
        .change_chat(&app.ws, "rewind:2", Some(&chat))
        .await
        .unwrap();
    assert_eq!(app.plan()["version"], 1);
    app.service
        .change_chat(&app.ws, "rewind:0", Some(&chat))
        .await
        .unwrap();
    assert!(app.plan().is_null());
}

#[tokio::test]
async fn a_build_message_beside_a_draft_can_change_the_model_and_keeps_the_plan() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(temp.path(), &[]).await;
    let plan = app.draft().await;
    let turn = app.send("Just do the first step", TurnMode::Normal).await;
    app.settled().await;
    assert_eq!(app.service.turn(&turn.id).unwrap().text, "Built it.");
    let (prompt, hint) = app.model.turns.lock().unwrap().last().unwrap().clone();
    assert!(prompt.contains("left Plan mode") && prompt.contains("Just do the first step"));
    assert_eq!(hint, None);
    assert_eq!(app.plan(), plan);
}

#[tokio::test]
async fn a_saved_project_keeps_a_readable_copy_of_its_plan() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let app = App::open(temp.path(), &[Act::Save("a"), Act::Save("b")]).await;
    app.core
        .save_project_folder(&app.ws, &app.revision().await, Some(project.clone()))
        .await
        .unwrap();
    let plan = app.draft().await;
    let id = plan["id"].as_str().unwrap();
    let file = project.join(format!(".cadpad/plans/a-plate-{}.md", &id[..8]));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.starts_with("# A plate\n\nVersion 1 · Not run yet\n"),
        "{text}"
    );
    assert!(text.contains("### 2. Second\n\n**Done when:** b exists") && text.contains("- Steel"));
    let scan = app.core.scan_external_changes(&app.ws).await.unwrap();
    assert_eq!(scan["changed"], false, "{scan}");

    app.act(PlanAction::Run).await.unwrap();
    app.settled().await;
    // The last save follows the plan's end.
    let mut text = String::new();
    for _ in 0..100 {
        text = std::fs::read_to_string(&file).unwrap();
        if text.contains("· Finished") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        text.contains("· Finished") && text.contains("### 1. First (done)"),
        "{text}"
    );
    assert!(text.contains("**Saved:**"), "{text}");

    // A deleted copy stays away until the plan changes again.
    std::fs::remove_file(&file).unwrap();
    app.send("Thanks", TurnMode::Normal).await;
    app.settled().await;
    assert!(!file.exists());
}

#[tokio::test]
async fn an_approved_plan_runs_to_the_end_and_one_step_can_be_undone() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(
        temp.path(),
        &[Act::Save("a"), Act::Save("b"), Act::Save("a")],
    )
    .await;
    app.draft().await;
    app.act(PlanAction::Run).await.unwrap();
    // The chat belongs to the plan while it runs.
    let busy = app.service.start(app.ws.clone(), "Hello".into()).await;
    assert_eq!(busy.unwrap_err().code(), "AGENT_BUSY");
    app.settled().await;
    let plan = app.plan();
    assert_eq!(plan["state"], "done", "{plan}");
    assert_eq!(statuses(&plan), ["done", "done"]);
    assert!(app.has_parameter("a").await && app.has_parameter("b").await);
    let second = app.model.turns.lock().unwrap().last().unwrap().0.clone();
    assert!(second.contains("Result: Added a"), "{second}");
    assert!(!second.contains("changed outside this plan"), "{second}");

    let chat = app.chat()["active_chat_id"].as_str().unwrap().to_owned();
    app.service
        .undo_plan_step(
            &app.ws,
            &chat,
            plan["id"].as_str().unwrap(),
            plan["steps"][0]["id"].as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(!app.has_parameter("a").await && app.has_parameter("b").await);
    assert_eq!(statuses(&app.plan()), ["pending", "done"]);
    app.act(PlanAction::Retry).await.unwrap();
    app.settled().await;
    assert_eq!(app.plan()["state"], "done", "{}", app.plan());
    assert!(app.has_parameter("a").await);
}

#[tokio::test]
async fn a_failed_step_pauses_the_plan_until_it_is_retried_or_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(temp.path(), &[Act::Claim, Act::Save("a"), Act::Claim]).await;
    app.draft().await;
    app.act(PlanAction::Run).await.unwrap();
    app.settled().await;
    let plan = app.plan();
    assert_eq!(
        (plan["state"].as_str(), plan["pause"]["reason"].as_str()),
        (Some("paused"), Some("failed"))
    );
    assert_eq!(statuses(&plan), ["failed", "pending"]);
    app.act(PlanAction::Retry).await.unwrap();
    app.settled().await;
    assert_eq!(statuses(&app.plan()), ["done", "failed"]);
    let hints = app
        .model
        .turns
        .lock()
        .unwrap()
        .iter()
        .map(|turn| turn.1.unwrap())
        .collect::<Vec<_>>();
    let step = |retry| RequestHint {
        kind: "plan_step",
        retry,
    };
    assert_eq!(hints[1..], [step(false), step(true), step(false)]);
    app.act(PlanAction::Skip).await.unwrap();
    app.settled().await;
    assert_eq!(statuses(&app.plan()), ["done", "skipped"]);
    assert_eq!(app.plan()["state"], "done");
}

#[tokio::test]
async fn an_answer_continues_the_step_and_an_outside_edit_is_mentioned() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(temp.path(), &[Act::Ask, Act::Save("a"), Act::Save("b")]).await;
    app.draft().await;
    app.act(PlanAction::Run).await.unwrap();
    app.settled().await;
    assert_eq!(
        app.plan()["pause"],
        json!({"reason":"question","message":"Which side?"})
    );
    let revision = app.revision().await;
    let (_, _, job) = app
        .core
        .edit_native(
            &app.ws,
            &revision,
            None,
            serde_json::from_value(
                json!({"kind":"add_parameter","name":"mine","parameter":{"value":2,"unit":"mm"}}),
            )
            .unwrap(),
            true,
            "user",
        )
        .await
        .unwrap();
    app.core
        .wait_job(&app.ws, &job.unwrap().id, Duration::from_secs(30), "user")
        .await
        .unwrap();
    app.send("The left one", TurnMode::Normal).await;
    app.settled().await;
    assert_eq!(app.plan()["state"], "done", "{}", app.plan());
    let turns = app.model.turns.lock().unwrap();
    assert!(turns[2].0.contains("Which side?") && turns[2].0.contains("The left one"));
    assert!(turns[2].0.contains("changed outside this plan"));
    assert!(!turns[3].0.contains("changed outside this plan"));
}

#[tokio::test]
async fn stopping_or_restarting_pauses_without_repeating_finished_steps() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::open(temp.path(), &[Act::Save("a"), Act::Hang]).await;
    app.draft().await;
    app.act(PlanAction::Run).await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while statuses(&app.plan()) != ["done", "running"] {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // The step's turn is recorded before it runs, so a restart now finds it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let restarted = service(&app.core, temp.path(), &app.model).await;
    let reopened = App {
        core: app.core.clone(),
        service: restarted,
        model: app.model.clone(),
        ws: app.ws.clone(),
    };
    assert_eq!(reopened.plan()["pause"]["reason"], "restarted");
    assert_eq!(statuses(&reopened.plan()), ["done", "pending"]);

    app.act(PlanAction::Stop).await.unwrap();
    app.settled().await;
    assert_eq!(app.plan()["pause"]["reason"], "stopped");
    assert_eq!(statuses(&app.plan()), ["done", "pending"]);
    *app.model.steps.lock().unwrap() = [Act::Save("b")].into();
    app.act(PlanAction::Retry).await.unwrap();
    app.settled().await;
    assert_eq!(app.plan()["state"], "done", "{}", app.plan());
    assert!(app.has_parameter("b").await);
}
