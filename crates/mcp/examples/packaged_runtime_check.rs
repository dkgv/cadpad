//! CLI-only check of the same resource layout used by the release desktop.
use cadpad_core::{Core, runtime::PackagedRuntime};
use cadpad_mcp::AppServer;
use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, ReadResourceRequestParams},
};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};

async fn call(peer: &rmcp::service::Peer<rmcp::RoleClient>, name: &str, args: Value) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(120),
        peer.call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    result.structured_content.unwrap()
}
async fn completed(peer: &rmcp::service::Peer<rmcp::RoleClient>, ws: &str, job: &Value) -> Value {
    let job = terminal(peer, ws, job).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    job
}
async fn terminal(peer: &rmcp::service::Peer<rmcp::RoleClient>, ws: &str, job: &Value) -> Value {
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let job = call(
                peer,
                "get_job",
                json!({"workspace_id":ws,"job_id":job["id"]}),
            )
            .await;
            if !matches!(job["state"].as_str(), Some("queued" | "running")) {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap()
}
async fn connect(
    runtime: &PackagedRuntime,
    connection: &std::path::Path,
    temporary: &std::path::Path,
) -> Result<
    (
        tokio::process::Child,
        rmcp::service::RunningService<rmcp::RoleClient, ()>,
    ),
    Box<dyn std::error::Error>,
> {
    let mut child = tokio::process::Command::new(&runtime.bridge)
        .args([
            "--connection",
            connection.to_str().unwrap(),
            "--client-name",
            "Packaged runtime check",
        ])
        .env_clear()
        .env("PATH", "")
        .env("HOME", temporary)
        .env("TMPDIR", temporary)
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let client = tokio::time::timeout(Duration::from_secs(10), ().serve((output, input))).await??;
    Ok((child, client))
}
async fn native_packaged(
    core: &Core,
    ws: &str,
    runtime: &PackagedRuntime,
    resources: &std::path::Path,
    child: &mut tokio::process::Child,
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    server: &cadpad_mcp::AppServer,
) -> Result<(), Box<dyn std::error::Error>> {
    let peer = client.peer();
    let _core = core;
    assert!(
        peer.list_tools(None)
            .await?
            .tools
            .iter()
            .any(|tool| tool.name == "edit_native")
    );
    let project = call(peer, "get_project", json!({"workspace_id":ws})).await;
    assert_eq!(project["entry_point"], "model.cadpad");
    let base = project["revision"].as_str().unwrap().to_string();
    let document = call(
        peer,
        "get_native_document",
        json!({"workspace_id":ws,"revision":base}),
    )
    .await;
    let digest = document["document_digest"].as_str().unwrap();
    let first = call(
        peer,
        "edit_native",
        json!({
            "workspace_id":ws,
            "revision":base,
            "document_digest":digest,
            "build":true,
            "edit":{"kind":"update_feature","part":"part:body","feature":"feat:base","params":{"size":[80.0,40.0,5.0]}}
        }),
    )
    .await;
    let job = completed(peer, ws, &first["job"]).await;
    let revision = job["resulting_revision"].as_str().unwrap().to_string();
    let project = call(peer, "get_project", json!({"workspace_id":ws})).await;
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!(
        (volume - 16000.0).abs() < 1e-3,
        "native starter volume {volume}"
    );
    let document = call(
        peer,
        "get_native_document",
        json!({"workspace_id":ws,"revision":revision}),
    )
    .await;
    let second = call(
        peer,
        "edit_native",
        json!({
            "workspace_id":ws,
            "revision":revision,
            "document_digest":document["document_digest"],
            "build":true,
            "edit":{"kind":"update_feature","part":"part:body","feature":"feat:base","params":{"size":[100.0,40.0,5.0]}}
        }),
    )
    .await;
    let job = completed(peer, ws, &second["job"]).await;
    let revision = job["resulting_revision"].as_str().unwrap().to_string();
    let project = call(peer, "get_project", json!({"workspace_id":ws})).await;
    let volume = project["model"]["parts"][0]["volume"].as_f64().unwrap();
    assert!((volume - 20000.0).abs() < 1e-3, "refined volume {volume}");
    let exported = call(
        peer,
        "export",
        json!({"workspace_id":ws,"revision":revision,"format":"STEP"}),
    )
    .await;
    let resource = peer
        .read_resource(ReadResourceRequestParams::new(
            exported["resource_uri"].as_str().unwrap(),
        ))
        .await?;
    use base64::Engine;
    let bytes = match &resource.contents[0] {
        rmcp::model::ResourceContents::BlobResourceContents { blob, .. } => {
            base64::engine::general_purpose::STANDARD.decode(blob)?
        }
        _ => panic!("Expected STEP resource"),
    };
    assert!(bytes.starts_with(b"ISO-10303-21;"));
    let document = call(
        peer,
        "get_native_document",
        json!({"workspace_id":ws,"revision":revision}),
    )
    .await;
    let rejected = peer
        .call_tool(
            CallToolRequestParams::new("edit_native".to_owned()).with_arguments(
                json!({
                    "workspace_id":ws,
                    "revision":revision,
                    "document_digest":document["document_digest"],
                    "build":false,
                    "edit":{"kind":"update_feature","part":"part:missing","feature":"feat:base","params":{"size":[1,1,1]}}
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await?;
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    let details = rejected.structured_content.unwrap();
    assert_eq!(details["code"], "UNKNOWN_REFERENCE");
    assert_eq!(details["details"]["part"], "part:missing");
    let project = call(peer, "get_project", json!({"workspace_id":ws})).await;
    assert_eq!(project["revision"], revision);
    let document = call(
        peer,
        "get_native_document",
        json!({"workspace_id":ws,"revision":revision}),
    )
    .await;
    let heavy = call(
        peer,
        "edit_native",
        json!({
            "workspace_id":ws,
            "revision":revision,
            "document_digest":document["document_digest"],
            "build":false,
            "edit":{
                "kind":"add_feature",
                "part":"part:body",
                "feature":{
                    "id":"feat:many",
                    "kind":"hole_pattern",
                    "params":{"diameter":0.4,"at":[1,1],"columns":64,"rows":64,"spacing_x":1.5,"spacing_y":1.5}
                }
            }
        }),
    )
    .await;
    let job = call(
        peer,
        "build",
        json!({"workspace_id":ws,"expected_base_revision":revision,"draft_id":heavy["draft_id"],"wait_ms":0}),
    )
    .await;
    call(
        peer,
        "cancel_job",
        json!({"workspace_id":ws,"job_id":job["id"]}),
    )
    .await;
    let cancelled = terminal(peer, ws, &job).await;
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    let project = call(peer, "get_project", json!({"workspace_id":ws})).await;
    assert_eq!(project["revision"], revision);
    child.kill().await?;
    tokio::time::timeout(Duration::from_secs(10), child.wait()).await??;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "status":"passed",
            "engine":"native",
            "resources":resources.canonicalize()?,
            "worker":runtime.worker,
            "guardian":runtime.guardian,
            "bridge":runtime.bridge,
            "entry_point":"model.cadpad",
            "initial_volume_mm3":16000.0,
            "refined_volume_mm3":20000.0,
            "step_export_bytes":bytes.len(),
            "failed_edit_preserves_revision":true,
            "cancelled_heavy_rebuild":true,
            "empty_path":true,
            "python_runtime":false,
            "ui_launched":false
        }))?
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        std::env::var("PATH").as_deref(),
        Ok(""),
        "Run this packaging probe with an empty PATH"
    );
    let resources = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Resources directory is required")?,
    );
    let runtime = PackagedRuntime::open(&resources)?;
    let temporary = tempfile::tempdir()?;
    let core = Core::open(temporary.path().join("app"), runtime.worker_config()).await?;
    let ws = core.create_workspace("packaging-check").await?;
    let server = AppServer::start(core.clone(), temporary.path().join("mcp")).await?;
    let (mut child, client) = connect(&runtime, server.connection_file(), temporary.path()).await?;
    let tools = client.peer().list_tools(None).await?;
    assert!(tools.tools.iter().any(|tool| tool.name == "build"));
    native_packaged(
        &core, &ws, &runtime, &resources, &mut child, &client, &server,
    )
    .await
}
