use cadpad_core::{Core, worker::WorkerConfig};
use cadpad_mcp::{AppServer, Client, Connection};
use rmcp::ServiceExt;
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

/// Only the current user may read this file.
#[cfg(unix)]
fn is_private(path: &std::path::Path) -> bool {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777 == 0o600
}
#[cfg(windows)]
fn is_private(path: &std::path::Path) -> bool {
    cadpad_core::windows_security::is_private_file(path).unwrap()
}

fn config() -> WorkerConfig {
    WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn project_file_tools_stay_inside_the_named_project() {
    use rmcp::model::CallToolRequestParams;
    use std::{fs, os::unix::fs::symlink};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let sibling = temp.path().join("project-sibling");
    fs::create_dir_all(project.join("parts")).unwrap();
    fs::create_dir_all(project.join("assets")).unwrap();
    fs::create_dir(&sibling).unwrap();
    fs::write(project.join("part.stl"), "solid part\nendsolid part\n").unwrap();
    fs::write(project.join("original.step"), "original data").unwrap();
    fs::write(project.join("second.step"), "second file").unwrap();
    fs::write(project.join("occupied.step"), "keep this").unwrap();
    fs::write(sibling.join("external.step"), "outside the project").unwrap();
    fs::write(sibling.join("root-check.step"), "original root check").unwrap();
    cadpad_core::portable::initialize_project_browser(&project).unwrap();
    symlink(&sibling, project.join("outside")).unwrap();
    symlink(sibling.join("external.step"), project.join("link.step")).unwrap();
    symlink(sibling.join("missing.step"), project.join("dangling.step")).unwrap();
    symlink("parts", project.join("parts-link")).unwrap();
    fs::hard_link(sibling.join("external.step"), project.join("hard.step")).unwrap();

    let core = Core::open(temp.path().join("app"), config()).await.unwrap();
    let opened = core.open_project(project.clone(), "user").await.unwrap();
    fs::write(project.join("parameters.json"), "metadata marker").unwrap();
    let ws = &opened.workspace_id;
    let scratch = core.create_workspace("user").await.unwrap();
    core.focus_workspace(&scratch).await.unwrap();
    let app = AppServer::start(core.clone(), temp.path().join("mcp"))
        .await
        .unwrap();
    let (server_transport, client_transport) = tokio::io::duplex(16 * 1024);
    let bridge =
        cadpad_mcp::mcp::Bridge::new(app.connection_file().into(), "File tools test".into());
    let server = tokio::spawn(async move { bridge.serve(server_transport).await.unwrap() });
    let client = ().serve(client_transport).await.unwrap();
    let server = server.await.unwrap();
    let catalog = client.peer().list_tools(None).await.unwrap();
    assert!(catalog.tools.iter().any(|t| t.name == "move_file"));
    let move_file = async |workspace: &str, source: &str, destination: &str| {
        client
            .peer()
            .call_tool(
                CallToolRequestParams::new("move_file").with_arguments(
                    json!({"workspace_id":workspace,"source":source,"destination":destination})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap()
    };
    let create_directory = async |workspace: &str, path: &str| {
        client
            .peer()
            .call_tool(
                CallToolRequestParams::new("create_directory").with_arguments(
                    json!({"workspace_id":workspace,"path":path})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap()
    };

    let outside_directory = sibling.join("escape");
    for path in [
        "",
        "../project-sibling/escape",
        outside_directory.to_str().unwrap(),
        "parts/../../project-sibling/escape",
        "outside/escape",
        "parts-link/via-link",
        "dangling.step/escape",
        ".cadpad/nested",
        "parameterſ.json",
        "occupied.step",
        "missing/nested",
    ] {
        let result = create_directory(ws, path).await;
        assert_eq!(result.is_error, Some(true), "{path:?}: {result:?}");
    }
    assert_eq!(
        create_directory(&scratch, "unsaved").await.is_error,
        Some(true)
    );
    assert!(!outside_directory.exists());
    assert!(!project.join("parts/via-link").exists());
    assert!(!project.join("missing").exists());
    assert!(!project.join(".cadpad/nested").exists());
    // Agents treat create_directory as an ensure operation: an existing
    // directory stays a success, matching the core tool contract.
    assert_eq!(create_directory(ws, "parts").await.is_error, Some(false));

    let (first, second) = tokio::join!(
        create_directory(ws, "parts/new"),
        create_directory(ws, "parts/new"),
    );
    // Ensuring a directory is idempotent: both concurrent calls succeed.
    assert_ne!(first.is_error, Some(true), "{first:?}");
    assert_ne!(second.is_error, Some(true), "{second:?}");
    let created = first.structured_content.unwrap();
    assert_eq!(created, json!({"workspace_id":ws,"path":"parts/new"}));
    assert_eq!(second.structured_content.unwrap(), created);
    let create_tool = cadpad_core::tools::definition("create_directory").unwrap();
    let schema = create_tool.output_schema.as_ref().unwrap();
    assert!(
        jsonschema::validator_for(schema)
            .unwrap()
            .is_valid(&created)
    );
    // MCP list_tools omits output_schema to keep tool-catalog token usage small.
    assert!(
        catalog
            .tools
            .iter()
            .all(|tool| tool.output_schema.is_none()),
        "MCP list_tools should omit output_schema to reduce token usage"
    );
    assert_eq!(fs::read_dir(project.join("parts/new")).unwrap().count(), 0);
    assert!(fs::read_dir(&project).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".cadpad-mkdir-")
    }));

    let outside = sibling.join("external.step");
    for (source, destination) in [
        ("../project-sibling/external.step", "parts/moved.step"),
        ("original.step", "parts/../../project-sibling/moved.step"),
        (outside.to_str().unwrap(), "parts/moved.step"),
        ("original.step", outside.to_str().unwrap()),
        ("original.step", r"..\project-sibling\moved.step"),
        ("original.step", "C:/outside.step"),
        ("original.step", "parts//moved.step"),
        ("original.step", "parts/bad\0.step"),
        ("outside/external.step", "parts/moved.step"),
        ("original.step", "outside/missing.step"),
        ("link.step", "parts/moved.step"),
        ("hard.step", "parts/moved.step"),
        ("original.step", "link.step"),
        ("original.step", "dangling.step"),
        ("original.step", "parts-link/moved.step"),
        ("original.step", "occupied.step"),
        ("original.step", "missing/moved.step"),
        ("parts", "other-parts"),
        (".cadpad/project.json", "parts/moved.step"),
        ("parameterſ.json", "parts/moved.step"),
        ("original.step", "PROJECT.JSON"),
    ] {
        let result = move_file(ws, source, destination).await;
        assert_eq!(
            result.is_error,
            Some(true),
            "{source:?} -> {destination:?}: {result:?}"
        );
    }
    assert_eq!(
        move_file(&scratch, "original.step", "parts/moved.step")
            .await
            .is_error,
        Some(true)
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside the project");
    assert!(!sibling.join("missing.step").exists());
    assert_eq!(
        fs::read_to_string(project.join("occupied.step")).unwrap(),
        "keep this"
    );
    assert_eq!(
        fs::read_to_string(project.join("parameters.json")).unwrap(),
        "metadata marker"
    );

    let (first, second) = tokio::join!(
        move_file(ws, "original.step", "assets/moved.step"),
        move_file(ws, "second.step", "assets/moved.step")
    );
    let (success, failure) = if first.is_error == Some(true) {
        (second, first)
    } else {
        (first, second)
    };
    assert_eq!(failure.is_error, Some(true));
    assert_ne!(success.is_error, Some(true), "{success:?}");
    let reply = success.structured_content.unwrap();
    let schema = cadpad_core::tools::definition("move_file")
        .unwrap()
        .output_schema
        .clone()
        .unwrap();
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&reply));
    assert_eq!(reply["workspace_id"], ws.as_str());
    assert_eq!(reply["destination"], "assets/moved.step");
    let (moved, moved_contents, untouched, untouched_contents) =
        if reply["source"] == "original.step" {
            (
                "original.step",
                "original data",
                "second.step",
                "second file",
            )
        } else {
            assert_eq!(reply["source"], "second.step");
            (
                "second.step",
                "second file",
                "original.step",
                "original data",
            )
        };
    assert_eq!(
        fs::read_to_string(project.join("assets/moved.step")).unwrap(),
        moved_contents
    );
    assert!(!project.join(moved).exists());
    assert_eq!(
        fs::read_to_string(project.join(untouched)).unwrap(),
        untouched_contents
    );
    assert_eq!(
        core.get_project(ws).await.unwrap()["revision"],
        opened.base_revision
    );

    // Swapping the configured root itself for a symlink must also fail.
    fs::rename(&project, temp.path().join("old-project")).unwrap();
    symlink(&sibling, &project).unwrap();
    assert_eq!(create_directory(ws, "escape").await.is_error, Some(true));
    assert!(!outside_directory.exists());
    assert_eq!(
        move_file(ws, "root-check.step", "renamed.step")
            .await
            .is_error,
        Some(true)
    );
    assert_eq!(
        fs::read_to_string(sibling.join("root-check.step")).unwrap(),
        "original root check"
    );
    assert!(!sibling.join("renamed.step").exists());
    client.cancel().await.unwrap();
    server.cancel().await.unwrap();
    app.shutdown().await;
}

#[tokio::test]
async fn authenticated_connections_share_real_projects_and_close_with_the_session() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::open(root.path().join("app"), config()).await.unwrap();
    assert_eq!(
        Core::open(root.path().join("app"), config())
            .await
            .err()
            .unwrap()
            .code(),
        "APP_UNAVAILABLE"
    );
    let ws = core.create_workspace("local-user").await.unwrap();
    let server = AppServer::start(core.clone(), root.path().join("connection"))
        .await
        .unwrap();
    assert!(is_private(server.connection_file()));
    // On Windows the endpoint is a named pipe, which has its own access list.
    #[cfg(unix)]
    {
        let connection: Connection =
            serde_json::from_slice(&std::fs::read(server.connection_file()).unwrap()).unwrap();
        assert!(is_private(std::path::Path::new(&connection.endpoint)));
    }
    let client = Client::connect(server.connection_file(), "Claude Code test")
        .await
        .unwrap();
    assert!(client.actor.starts_with("external:Claude Code test:"));
    // Model the fields consumed by an older bridge that cannot read the new
    // transport projection. It must not promise an incompatible native shape.
    #[derive(serde::Deserialize)]
    struct LegacyTool {
        name: String,
        #[serde(default)]
        output_schema: Option<serde_json::Value>,
    }
    let definitions = client.definitions().await.unwrap();
    let legacy: Vec<LegacyTool> = serde_json::from_value(definitions.clone()).unwrap();
    for name in ["capture_views", "export"] {
        assert!(
            legacy
                .iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .output_schema
                .is_none()
        );
        let advertised = definitions
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert_eq!(
            &advertised["mcp_output_schema"],
            cadpad_core::tools::definition(name)
                .unwrap()
                .mcp_output_schema
                .as_ref()
                .unwrap()
        );
        assert!(
            cadpad_core::tools::definition(name)
                .unwrap()
                .output_schema
                .is_some(),
            "shared native contract must remain available"
        );
    }
    assert!(
        legacy
            .iter()
            .find(|tool| tool.name == "build")
            .unwrap()
            .output_schema
            .is_some()
    );
    let project = client
        .call("get_project", json!({"workspace_id":ws}))
        .await
        .unwrap();
    assert!(project["revision"].is_string());
    assert_eq!(
        client
            .call(
                "update_source",
                json!({"workspace_id":ws,"expected_base_revision":project["revision"],"changes":{}})
            )
            .await
            .unwrap_err()
            .code(),
        "UNSUPPORTED_OPERATION"
    );
    assert!(server.disconnect(&client.session_id).await.unwrap() >= 1);
    assert!(
        client
            .call("get_project", json!({"workspace_id":ws}))
            .await
            .is_err()
    );
    server.shutdown().await;
    assert!(!server.connection_file().exists());
}

#[tokio::test]
async fn invalid_tokens_and_public_credentials_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::open(root.path().join("app"), config()).await.unwrap();
    let server = AppServer::start(core, root.path().join("connection"))
        .await
        .unwrap();
    let mut connection: Connection =
        serde_json::from_slice(&std::fs::read(server.connection_file()).unwrap()).unwrap();
    connection.token = "invalid".into();
    let bad = root.path().join("bad.json");
    let contents = serde_json::to_vec(&connection).unwrap();
    #[cfg(unix)]
    {
        std::fs::write(&bad, &contents).unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    std::io::Write::write_all(
        &mut cadpad_core::windows_security::create_private_file(&bad).unwrap(),
        &contents,
    )
    .unwrap();
    assert_eq!(
        Client::connect(&bad, "test").await.err().unwrap().code(),
        "INVALID_AUTH"
    );
    #[cfg(unix)]
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
    // A file that inherits its access list from the folder.
    #[cfg(windows)]
    {
        std::fs::remove_file(&bad).unwrap();
        std::fs::write(&bad, &contents).unwrap();
    }
    assert_eq!(
        Client::connect(&bad, "test").await.err().unwrap().code(),
        "INVALID_AUTH"
    );
    assert!(server.sessions().await.is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn tool_catalog_publishes_execution_policy_limits_and_examples() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("absent-app/connection.json");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cadpad-mcp"))
        .arg("--connection")
        .arg(&missing)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let mcp = ().serve((output, input)).await.unwrap();
    let catalog = mcp.peer().list_tools(None).await.unwrap();
    let tool = |name: &str| {
        catalog
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };

    let edit = tool("edit_native");
    let meta = &edit.meta.as_ref().expect("edit_native metadata").0;
    let policy = &meta["execution_policy"];
    assert_eq!(
        policy["version"],
        json!(cadpad_core::tools::NATIVE_TOOL_SCHEMA_VERSION)
    );
    assert_eq!(policy["kind"], json!("revision_checked_draft"));
    assert_eq!(policy["mutates_document"], json!(true));
    assert_eq!(policy["revision_checked"], json!(true));
    assert_eq!(
        policy["routing_order"],
        json!([
            "parameter_patch",
            "ordinary_typed_operations",
            "internal_generator"
        ])
    );
    assert!(meta["limits"]["revision_check"].is_string());
    assert!(
        meta["examples"]
            .as_array()
            .is_some_and(|examples| !examples.is_empty())
    );
    let annotations = edit.annotations.as_ref().expect("edit_native annotations");
    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.destructive_hint, Some(true));

    let graph = tool("native_graph");
    let meta = &graph.meta.as_ref().expect("native_graph metadata").0;
    assert_eq!(meta["execution_policy"]["kind"], json!("read_only"));
    assert_eq!(
        meta["limits"]["page_max"],
        json!(500),
        "native_graph publishes its page bounds"
    );
    let annotations = graph.annotations.as_ref().expect("native_graph annotations");
    assert_eq!(annotations.read_only_hint, Some(true));
    assert_eq!(annotations.destructive_hint, Some(false));

    // Non-native tools keep the legacy catalog shape for older clients.
    let build = tool("build");
    assert!(build.meta.is_none());
    assert!(build.annotations.is_none());
}

#[tokio::test]
async fn cli_connections_share_only_the_registered_turn_actor() {
    let temp = tempfile::tempdir().unwrap();
    let core = Core::open(temp.path().join("app"), config()).await.unwrap();
    let app = AppServer::start(core.clone(), temp.path().join("mcp"))
        .await
        .unwrap();
    let actor = "builtin:turn";
    let name = core.register_cli_turn(cadpad_core::actors::CliTurn {
        actor: actor.into(),
        label: "Cadpad CLI".into(),
        workspace: "target".into(),
        opened: Default::default(),
    });
    let connect = |name| Client::connect(app.connection_file(), name);
    let first = connect(&name).await.unwrap();
    assert_eq!(first.actor, actor);
    drop(first);
    let second = connect(&name).await.unwrap();
    assert_eq!(second.actor, actor);
    assert_ne!(connect("Cadpad CLI").await.unwrap().actor, actor);
    core.ensure_actor_active(actor).unwrap();
    core.revoke_actor(actor).await;
    assert_ne!(connect(&name).await.unwrap().actor, actor);
    assert!(second.call("get_project", json!({})).await.is_err());
    app.shutdown().await;
}
