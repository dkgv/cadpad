use cadpad_agent::{
    credentials::Secret,
    provider::{
        Anthropic, Block, EventDecoder, Message, OpenRouter, OutputClock, Provider,
        ProviderRequest, Role, StopReason,
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
fn frame(event: Value) -> String {
    format!(
        "event: {}\ndata: {event}\n\n",
        event["type"].as_str().unwrap_or("message")
    )
}
async fn server(body: Vec<u8>, status: &str) -> (String, tokio::task::JoinHandle<Value>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let status = status.to_string();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut length = 0;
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
        assert!(length < 2 * 1024 * 1024);
        assert!(headers.to_lowercase().contains("x-api-key: test-secret"));
        assert!(headers.contains("2023-06-01"));
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload).await.unwrap();
        let stream = reader.get_mut();
        stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await.unwrap();
        for chunk in body.chunks(3) {
            if stream.write_all(chunk).await.is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
        serde_json::from_slice(&payload).unwrap()
    });
    (format!("http://{address}/v1/messages"), task)
}
fn openrouter_frame(event: Value) -> String {
    format!("data: {event}\n\n")
}
async fn openrouter_server(
    body: Vec<u8>,
    status: &str,
) -> (String, tokio::task::JoinHandle<Value>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let status = status.to_string();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut length = 0;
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
        assert!(length < 2 * 1024 * 1024);
        assert!(
            headers
                .to_lowercase()
                .contains("authorization: bearer test-secret")
        );
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload).await.unwrap();
        let stream = reader.get_mut();
        stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await.unwrap();
        for chunk in body.chunks(5) {
            if stream.write_all(chunk).await.is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
        serde_json::from_slice(&payload).unwrap()
    });
    (format!("http://{address}/api/v1/chat/completions"), task)
}
fn request() -> ProviderRequest {
    ProviderRequest {
        system: "cadpad test".into(),
        messages: vec![Message::text(Role::User, "Create a plate".into())],
        tools: cadpad_core::tools::definitions(),
        max_tokens: 8192,
        conversation_id: None,
        turn_id: None,
        hint: None,
    }
}
#[tokio::test]
async fn fragmented_streams_preserve_tools_images_native_signatures_and_visible_text() {
    let events = vec![
        json!({"type":"message_start","message":{"content":[]}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private reasoning"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signed"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"A plate — 50 mm"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"tool-1","name":"get_project","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"workspace_id\":"}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"workspace\"}"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        json!({"type":"message_stop"}),
    ];
    let body = events
        .into_iter()
        .map(frame)
        .collect::<String>()
        .into_bytes();
    let (url, server) = server(body, "200 OK").await;
    let provider = Anthropic::with_endpoint(
        &url,
        "test-model".into(),
        Secret::new("test-secret".into()).unwrap(),
    )
    .unwrap();
    let text = Arc::new(Mutex::new(String::new()));
    let output = text.clone();
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let reply = provider
        .respond(
            request(),
            cancel,
            Arc::new(move |delta| output.lock().unwrap().push_str(&delta)),
            OutputClock::new(),
        )
        .await
        .unwrap();
    assert_eq!(*text.lock().unwrap(), "A plate — 50 mm");
    assert!(matches!(reply.stop, StopReason::ToolUse));
    assert!(
        matches!(&reply.content[2],Block::ToolUse{input,..} if input["workspace_id"]=="workspace")
    );
    let mut next = request();
    next.messages.push(Message {
        role: Role::Assistant,
        content: reply.content,
    });
    next.messages.push(Message {
        role: Role::User,
        content: vec![Block::ToolResult {
            tool_use_id: "tool-1".into(),
            result: json!({"revision":"r1","image":{"mime_type":"image/png","data":"png-data"}}),
            is_error: false,
        }],
    });
    let body = provider.body(&next);
    assert_eq!(body["messages"][1]["content"][0]["signature"], "signed");
    assert_eq!(
        body["messages"][2]["content"][0]["content"][1]["source"]["data"],
        "png-data"
    );
    let received = server.await.unwrap();
    assert_eq!(
        received["tools"][0]["input_schema"],
        cadpad_core::tools::definitions()[0].input_schema
    );
    assert_eq!(received["model"], "test-model");
    assert!(received.get("api_key").is_none());
}
#[tokio::test]
async fn incomplete_tool_json_and_upstream_errors_never_return_executable_calls_or_keys() {
    for (body, status, code) in [
        (
            vec![
                json!({"type":"message_start"}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool","name":"update_source","input":{}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"changes\":"}}),
            ],
            "200 OK",
            "LLM_PROTOCOL_ERROR",
        ),
        (
            vec![
                json!({"type":"error","error":{"type":"overloaded_error","message":"test-secret"}}),
            ],
            "200 OK",
            "LLM_UNAVAILABLE",
        ),
        (
            vec![json!({"message":"test-secret"})],
            "401 Unauthorized",
            "LLM_AUTHENTICATION_FAILED",
        ),
    ] {
        let body = body.into_iter().map(frame).collect::<String>().into_bytes();
        let (url, server) = server(body, status).await;
        let provider = Anthropic::with_endpoint(
            &url,
            "test-model".into(),
            Secret::new("test-secret".into()).unwrap(),
        )
        .unwrap();
        let (_send, cancel) = tokio::sync::watch::channel(false);
        let error = provider
            .respond(request(), cancel, Arc::new(|_| {}), OutputClock::new())
            .await
            .unwrap_err();
        assert_eq!(error.code(), code);
        assert!(!error.to_string().contains("test-secret"));
        server.await.unwrap();
    }
    assert!(
        Anthropic::with_endpoint(
            "https://untrusted.example/v1/messages",
            "test".into(),
            Secret::new("test-secret".into()).unwrap()
        )
        .is_err()
    );
}
#[test]
fn sse_accepts_mixed_line_endings_comments_and_split_utf8_but_bounds_a_single_event() {
    let bytes =
        ": ping\r\nevent: x\r\ndata: {\"value\":\"ø\"}\r\n\r\ndata: {\"value\":2}\n\n".as_bytes();
    let mut decoder = EventDecoder::default();
    let mut events = vec![];
    for byte in bytes {
        events.extend(decoder.push(&[*byte]).unwrap());
    }
    assert_eq!(events, vec![json!({"value":"ø"}), json!({"value":2})]);
    assert!(
        EventDecoder::default()
            .push(&vec![b'x'; 512 * 1024 + 1])
            .is_err()
    );
}

#[tokio::test]
async fn cancellation_interrupts_a_live_http_stream_without_waiting_for_provider_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let server_release = release.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"message_start\"}\n\n").await.unwrap();
        let _ = entered.send(());
        server_release.notified().await;
    });
    let provider = Anthropic::with_endpoint(
        &format!("http://{address}/v1/messages"),
        "test-model".into(),
        Secret::new("test-secret".into()).unwrap(),
    )
    .unwrap();
    let (cancel, signal) = tokio::sync::watch::channel(false);
    let request = tokio::spawn(async move {
        provider
            .respond(request(), signal, Arc::new(|_| {}), OutputClock::new())
            .await
    });
    started.await.unwrap();
    cancel.send(true).unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), request)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), "CANCELLED");
    release.notify_one();
    server.await.unwrap();
}

#[test]
fn openrouter_body_uses_openai_messages_tools_and_data_url_images() {
    let provider = OpenRouter::new(
        "anthropic/claude-sonnet".into(),
        Secret::new("test-secret".into()).unwrap(),
    )
    .unwrap();
    let mut request = request();
    request.messages = vec![
        Message {
            role: Role::User,
            content: vec![
                Block::Text {
                    text: "Look at this".into(),
                },
                Block::Native {
                    value: json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"png-data"}}),
                },
            ],
        },
        Message {
            role: Role::Assistant,
            content: vec![
                Block::Text {
                    text: "Checking".into(),
                },
                Block::ToolUse {
                    id: "call-1".into(),
                    name: "get_project".into(),
                    input: json!({"workspace_id":"w"}),
                },
                Block::Native {
                    value: json!({"type":"openrouter_reasoning_details","details":[{"type":"reasoning.text","text":"why"}]}),
                },
            ],
        },
        Message {
            role: Role::User,
            content: vec![
                Block::ToolResult {
                    tool_use_id: "call-1".into(),
                    result: json!({"images":[{"label":"front","mime_type":"image/png","data":"front-png"}]}),
                    is_error: false,
                },
                Block::Text {
                    text: "Continue".into(),
                },
            ],
        },
    ];
    let body = provider.body(&request);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"][0]["text"], "Look at this");
    assert_eq!(
        body["messages"][1]["content"][1]["image_url"]["url"],
        "data:image/png;base64,png-data"
    );
    assert_eq!(body["messages"][2]["content"], "Checking");
    assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call-1");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["arguments"],
        "{\"workspace_id\":\"w\"}"
    );
    assert_eq!(body["messages"][2]["reasoning_details"][0]["text"], "why");
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["tool_call_id"], "call-1");
    assert_eq!(
        serde_json::from_str::<Value>(body["messages"][3]["content"].as_str().unwrap()).unwrap(),
        json!({})
    );
    assert_eq!(body["messages"][4]["content"][0]["text"], "Continue");
    assert_eq!(body["messages"][4]["content"][1]["text"], "front");
    assert_eq!(
        body["messages"][4]["content"][2]["image_url"]["url"],
        "data:image/png;base64,front-png"
    );
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        cadpad_core::tools::definitions()[0].input_schema
    );
    assert_eq!(body["tools"][0]["type"], "function");
    request.tools = vec![];
    assert!(provider.body(&request).get("tools").is_none());
}

#[tokio::test]
async fn openrouter_fragmented_stream_keeps_reasoning_text_and_tool_calls() {
    let events = vec![
        json!({"choices":[{"delta":{"role":"assistant","reasoning":"considering"}}]}),
        json!({"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"considering","index":0}]}}]}),
        json!({"choices":[{"delta":{"content":"A plate — 50 mm"}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":"get_project","arguments":"{\"workspace_id\":"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"w\"}"}}]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":4200,"completion_tokens":120,"prompt_tokens_details":{"cached_tokens":3000}}}),
    ];
    let mut body = events.into_iter().map(openrouter_frame).collect::<String>();
    body.push_str("data: [DONE]\n\n");
    let (url, server) = openrouter_server(body.into_bytes(), "200 OK").await;
    let provider = OpenRouter::with_endpoint(
        &url,
        "anthropic/claude-sonnet".into(),
        Secret::new("test-secret".into()).unwrap(),
    )
    .unwrap();
    let text = Arc::new(Mutex::new(String::new()));
    let output = text.clone();
    let (_send, cancel) = tokio::sync::watch::channel(false);
    let reply = provider
        .respond(
            request(),
            cancel,
            Arc::new(move |delta| output.lock().unwrap().push_str(&delta)),
            OutputClock::new(),
        )
        .await
        .unwrap();
    let usage = reply.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cached_input_tokens
        ),
        (4200, 120, 3000)
    );
    assert_eq!(*text.lock().unwrap(), "A plate — 50 mm");
    assert!(matches!(reply.stop, StopReason::ToolUse));
    assert!(
        matches!(&reply.content[0], Block::Native { value } if value["details"][0]["text"] == "considering")
    );
    assert!(matches!(&reply.content[1], Block::Text { text } if text == "A plate — 50 mm"));
    assert!(
        matches!(&reply.content[2], Block::ToolUse { id, name, input } if id == "call-1" && name == "get_project" && input["workspace_id"] == "w")
    );
    let received = server.await.unwrap();
    assert_eq!(received["model"], "anthropic/claude-sonnet");
    assert_eq!(received["stream"], true);
    assert_eq!(received["messages"][0]["role"], "system");
    assert_eq!(
        received["tools"][0]["function"]["parameters"],
        cadpad_core::tools::definitions()[0].input_schema
    );
}

#[tokio::test]
async fn openrouter_errors_and_incomplete_streams_never_return_executable_calls_or_keys() {
    for (body, status, code) in [
        (
            vec![json!({"error":{"type":"insufficient_quota","message":"test-secret"}})]
                .into_iter()
                .map(openrouter_frame)
                .collect::<String>()
                .into_bytes(),
            "200 OK",
            "LLM_UNAVAILABLE",
        ),
        (
            vec![json!({"message":"test-secret"})].into_iter().map(openrouter_frame).collect::<String>().into_bytes(),
            "401 Unauthorized",
            "LLM_AUTHENTICATION_FAILED",
        ),
        (
            vec![
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":"update_source","arguments":"{\"changes\":"}}]}}]}),
                json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            ]
            .into_iter()
            .map(openrouter_frame)
            .collect::<String>()
            .into_bytes(),
            "200 OK",
            "LLM_PROTOCOL_ERROR",
        ),
    ] {
        let (url, server) = openrouter_server(body, status).await;
        let provider = OpenRouter::with_endpoint(
            &url,
            "anthropic/claude-sonnet".into(),
            Secret::new("test-secret".into()).unwrap(),
        )
        .unwrap();
        let (_send, cancel) = tokio::sync::watch::channel(false);
        let error = provider
            .respond(request(), cancel, Arc::new(|_| {}), OutputClock::new())
            .await
            .unwrap_err();
        assert_eq!(error.code(), code);
        assert!(!error.to_string().contains("test-secret"));
        server.await.unwrap();
    }
    assert!(
        OpenRouter::with_endpoint(
            "https://untrusted.example/api/v1/chat/completions",
            "anthropic/claude-sonnet".into(),
            Secret::new("test-secret".into()).unwrap()
        )
        .is_err()
    );
}

#[tokio::test]
async fn openrouter_accepts_empty_trailers_but_never_executes_incomplete_edits() {
    for (finish, trailer, expected) in [
        (
            "tool_calls",
            json!({"delta":{"content":null},"finish_reason":"tool_calls"}),
            "tool",
        ),
        (
            "tool_calls",
            json!({"delta":{},"finish_reason":null}),
            "tool",
        ),
        (
            "tool_calls",
            json!({"delta":{"content":"unexpected"}}),
            "error",
        ),
        (
            "tool_calls",
            json!({"delta":{},"finish_reason":"length"}),
            "error",
        ),
        (
            "length",
            json!({"delta":{},"finish_reason":"length"}),
            "cutoff",
        ),
    ] {
        let args = if finish == "length" {
            "{\"changes\":"
        } else {
            "{}"
        };
        let events = [
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":"update_source","arguments":args}}]},"finish_reason":finish}]}),
            json!({"choices":[trailer],"usage":{"prompt_tokens":800,"completion_tokens":120}}),
        ];
        let body =
            events.into_iter().map(openrouter_frame).collect::<String>() + "data: [DONE]\n\n";
        let (url, server) = openrouter_server(body.into_bytes(), "200 OK").await;
        let provider = OpenRouter::with_endpoint(
            &url,
            "test-model".into(),
            Secret::new("test-secret".into()).unwrap(),
        )
        .unwrap();
        let (_send, cancel) = tokio::sync::watch::channel(false);
        let result = provider
            .respond(request(), cancel, Arc::new(|_| {}), OutputClock::new())
            .await;
        server.await.unwrap();
        if expected == "error" {
            assert_eq!(result.unwrap_err().code(), "LLM_PROTOCOL_ERROR");
            continue;
        }
        let reply = result.unwrap();
        assert_eq!(reply.usage.unwrap().input_tokens, 800);
        if expected == "cutoff" {
            assert!(matches!(reply.stop, StopReason::MaxTokens));
            assert!(reply.content.is_empty());
        } else {
            assert!(matches!(reply.stop, StopReason::ToolUse));
            assert_eq!(reply.content.len(), 1);
        }
    }
}
