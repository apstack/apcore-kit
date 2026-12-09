use super::*;
use crate::mcp::server::types::{ServerCapabilities, TextContent, ToolsCapability};

// ---- TransportKind::from_str tests ----

#[test]
fn transport_kind_from_str_stdio() {
    assert_eq!(
        "stdio".parse::<TransportKind>().unwrap(),
        TransportKind::Stdio
    );
}

#[test]
fn transport_kind_from_str_streamable_http() {
    assert_eq!(
        "streamable-http".parse::<TransportKind>().unwrap(),
        TransportKind::StreamableHttp
    );
}

#[test]
fn transport_kind_from_str_sse() {
    assert_eq!("sse".parse::<TransportKind>().unwrap(), TransportKind::Sse);
}

#[test]
fn transport_kind_from_str_case_insensitive() {
    assert_eq!(
        "STDIO".parse::<TransportKind>().unwrap(),
        TransportKind::Stdio
    );
    assert_eq!(
        "Streamable-Http".parse::<TransportKind>().unwrap(),
        TransportKind::StreamableHttp
    );
    assert_eq!("SSE".parse::<TransportKind>().unwrap(), TransportKind::Sse);
}

#[test]
fn transport_kind_from_str_unknown_returns_err() {
    let result = "unknown".parse::<TransportKind>();
    assert!(result.is_err());
    assert_eq!(
        result.unwrap_err().to_string(),
        "unknown transport: \"unknown\""
    );
}

// ---- TransportKind::address tests ----

#[test]
fn transport_kind_stdio_address() {
    assert_eq!(TransportKind::Stdio.address("127.0.0.1", 8000), "stdio");
}

#[test]
fn transport_kind_streamable_http_address() {
    assert_eq!(
        TransportKind::StreamableHttp.address("127.0.0.1", 8000),
        "http://127.0.0.1:8000"
    );
}

#[test]
fn transport_kind_sse_address() {
    assert_eq!(
        TransportKind::Sse.address("0.0.0.0", 9090),
        "http://0.0.0.0:9090"
    );
}

// ---- TransportKind Display tests ----

#[test]
fn transport_kind_display() {
    assert_eq!(TransportKind::Stdio.to_string(), "stdio");
    assert_eq!(TransportKind::StreamableHttp.to_string(), "streamable-http");
    assert_eq!(TransportKind::Sse.to_string(), "sse");
}

// ---- MCPServerConfig default tests ----

#[test]
fn config_default_values() {
    let config = MCPServerConfig::default();
    assert_eq!(config.transport, TransportKind::Stdio);
    assert_eq!(config.host, "127.0.0.1");
    assert_eq!(config.port, 8000);
    assert_eq!(config.name, "apcore-mcp");
    assert_eq!(config.version, None);
    assert!(!config.validate_inputs);
    assert!(config.require_auth);
    assert_eq!(config.tags, None);
    assert_eq!(config.prefix, None);
    assert_eq!(config.exempt_paths, None);
}

#[test]
fn config_can_be_customized() {
    let config = MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        host: "0.0.0.0".to_string(),
        port: 9090,
        name: "my-server".to_string(),
        version: Some("1.0.0".to_string()),
        validate_inputs: true,
        require_auth: false,
        tags: Some(vec!["tag1".to_string()]),
        prefix: Some("my_prefix".to_string()),
        exempt_paths: Some(HashSet::from(["/_health".to_string()])),
        ..Default::default()
    };
    assert_eq!(config.transport, TransportKind::StreamableHttp);
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 9090);
    assert_eq!(config.name, "my-server");
    assert_eq!(config.version, Some("1.0.0".to_string()));
    assert!(config.validate_inputs);
    assert!(!config.require_auth);
    assert_eq!(config.tags.as_ref().unwrap().len(), 1);
    assert_eq!(config.prefix, Some("my_prefix".to_string()));
    assert!(config.exempt_paths.as_ref().unwrap().contains("/_health"));
}

// ---- MCPServer with config tests ----

#[test]
fn server_new_with_config() {
    let config = MCPServerConfig {
        name: "test-server".to_string(),
        transport: TransportKind::StreamableHttp,
        host: "0.0.0.0".to_string(),
        port: 9090,
        ..Default::default()
    };
    let server = MCPServer::new(config);
    assert_eq!(server.name(), "test-server");
    assert_eq!(server.transport(), TransportKind::StreamableHttp);
    assert_eq!(server.address(), "http://0.0.0.0:9090");
}

#[test]
fn server_with_params_legacy_api() {
    let server = MCPServer::with_params("test", "stdio", "127.0.0.1", 0);
    assert_eq!(server.name(), "test");
    assert_eq!(server.transport(), TransportKind::Stdio);
    assert_eq!(server.address(), "stdio");
}

#[test]
fn server_address_delegates_to_transport_kind() {
    let stdio = MCPServer::new(MCPServerConfig::default());
    assert_eq!(stdio.address(), "stdio");

    let http = MCPServer::new(MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        host: "localhost".to_string(),
        port: 3000,
        ..Default::default()
    });
    assert_eq!(http.address(), "http://localhost:3000");
}

#[test]
fn server_config_accessor() {
    let config = MCPServerConfig {
        validate_inputs: true,
        require_auth: false,
        ..Default::default()
    };
    let server = MCPServer::new(config);
    assert!(server.config().validate_inputs);
    assert!(!server.config().require_auth);
}

// ---- Task 4: RegistryOrExecutor and struct completeness ----

#[test]
fn registry_or_executor_registry_variant() {
    let reg = Arc::new(apcore::registry::registry::Registry::new());
    let roe = RegistryOrExecutor::Registry(reg);
    assert!(matches!(roe, RegistryOrExecutor::Registry(_)));
}

#[test]
fn registry_or_executor_executor_variant() {
    let exec = Arc::new(apcore::executor::Executor::new(
        apcore::registry::registry::Registry::new(),
        apcore::Config::default(),
    ));
    let roe = RegistryOrExecutor::Executor(exec);
    assert!(matches!(roe, RegistryOrExecutor::Executor(_)));
}

#[test]
fn server_with_registry_or_executor_stores_it() {
    let reg = Arc::new(apcore::registry::registry::Registry::new());
    let roe = RegistryOrExecutor::Registry(reg);
    let server = MCPServer::with_registry_or_executor(roe, MCPServerConfig::default());
    assert!(server.registry_or_executor().is_some());
    assert!(matches!(
        server.registry_or_executor().unwrap(),
        RegistryOrExecutor::Registry(_)
    ));
}

#[test]
fn server_new_has_no_registry_or_executor() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(server.registry_or_executor().is_none());
}

#[test]
fn server_not_running_after_construction() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(!server.is_running());
    assert!(server.join_handle.is_none());
    assert!(server.shutdown_tx.is_none());
}

#[test]
fn server_new_with_stdio_address() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert_eq!(server.address(), "stdio");
}

#[test]
fn server_new_with_streamable_http_address() {
    let config = MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        ..Default::default()
    };
    let server = MCPServer::new(config);
    assert_eq!(server.address(), "http://127.0.0.1:8000");
}

#[test]
fn server_new_with_custom_host_port_address() {
    let config = MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        host: "10.0.0.1".to_string(),
        port: 3000,
        ..Default::default()
    };
    let server = MCPServer::new(config);
    assert_eq!(server.address(), "http://10.0.0.1:3000");
}

// ---- Task 5: Server lifecycle tests ----

#[tokio::test]
async fn start_is_idempotent() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    assert!(server.is_running());
    // Second start is a no-op.
    server.start().await.unwrap();
    assert!(server.is_running());
    // Clean up.
    server.stop().await.unwrap();
}

#[tokio::test]
async fn stop_on_unstarted_server_is_noop() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    assert!(!server.is_running());
    // Should not panic or error.
    server.stop().await.unwrap();
    assert!(!server.is_running());
}

#[tokio::test]
async fn start_then_stop_does_not_panic() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    assert!(server.is_running());
    server.stop().await.unwrap();
    assert!(!server.is_running());
}

#[tokio::test]
async fn after_stop_wait_completes() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    server.stop().await.unwrap();
    // wait on a stopped server should return immediately.
    server.wait().await.unwrap();
}

#[tokio::test]
async fn wait_on_unstarted_server_returns_immediately() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.wait().await.unwrap();
}

#[tokio::test]
async fn stop_then_is_running_false() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    assert!(server.is_running());
    server.stop().await.unwrap();
    assert!(!server.is_running());
    assert!(server.shutdown_tx.is_none());
}

#[tokio::test]
async fn start_with_handlers_drives_transport_and_stops() {
    // [H-2] When tool handlers are registered, start() drives the
    // configured transport. Use streamable-HTTP on an ephemeral-ish port
    // so the transport future is actually entered, then stop() must race
    // the shutdown channel and tear the server down cleanly.
    // Grab a free port from the OS, then release it so the server can bind.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let config = MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        host: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut server = MCPServer::new(config);
    server.list_tools_handler = Some(Arc::new(Vec::new));
    server.call_tool_handler = Some(Arc::new(|_n, _a, _e| {
        Box::pin(async { CallToolResult::new(vec![], false) })
    }));
    assert!(server.has_tool_handlers());

    server.start().await.unwrap();
    assert!(server.is_running());
    // Give the transport a moment to bind.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    server.stop().await.unwrap();
    assert!(!server.is_running());
}

// ---- Handler tests ----

#[test]
fn has_tool_handlers_false_by_default() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(!server.has_tool_handlers());
}

#[test]
fn has_resource_handlers_false_by_default() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(!server.has_resource_handlers());
}

#[test]
fn has_tool_handlers_true_when_both_set() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.list_tools_handler = Some(Arc::new(Vec::new));
    // Only list_tools set — should still be false
    assert!(!server.has_tool_handlers());

    server.call_tool_handler = Some(Arc::new(|_name, _args, _extra| {
        Box::pin(async { CallToolResult::new(vec![], false) })
    }));
    assert!(server.has_tool_handlers());
}

#[test]
fn has_resource_handlers_true_when_both_set() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.list_resources_handler = Some(Arc::new(Vec::new));
    assert!(!server.has_resource_handlers());

    server.read_resource_handler = Some(Arc::new(|_uri| Box::pin(async { Ok(vec![]) })));
    assert!(server.has_resource_handlers());
}

#[test]
fn list_tools_returns_none_when_no_handler() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(server.list_tools().is_none());
}

#[test]
fn list_tools_returns_tools_from_handler() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.list_tools_handler = Some(Arc::new(|| {
        vec![Tool {
            output_schema: None,
            name: "test-tool".to_string(),
            description: "A test tool".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: None,
            meta: None,
        }]
    }));
    let tools = server.list_tools().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "test-tool");
}

#[tokio::test]
async fn call_tool_returns_none_when_no_handler() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(server.call_tool("foo".into(), Value::Null, None).is_none());
}

#[tokio::test]
async fn call_tool_invokes_handler() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.call_tool_handler = Some(Arc::new(|_name, _args, _extra| {
        Box::pin(async move { CallToolResult::new(vec![], false) })
    }));
    let fut = server.call_tool("my-tool".into(), Value::Null, None);
    assert!(fut.is_some());
    let result = fut.unwrap().await;
    assert!(!result.is_error);
}

#[test]
fn list_resources_returns_none_when_no_handler() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(server.list_resources().is_none());
}

#[test]
fn read_resource_returns_none_when_no_handler() {
    let server = MCPServer::new(MCPServerConfig::default());
    assert!(server.read_resource("test://uri".into()).is_none());
}

// ---- Integration: server start/stop lifecycle with address checks ----

#[tokio::test]
async fn address_consistent_before_and_after_start() {
    let config = MCPServerConfig {
        transport: TransportKind::StreamableHttp,
        host: "0.0.0.0".to_string(),
        port: 9090,
        ..Default::default()
    };
    let mut server = MCPServer::new(config);
    let addr_before = server.address();
    server.start().await.unwrap();
    let addr_during = server.address();
    server.stop().await.unwrap();
    let addr_after = server.address();
    assert_eq!(addr_before, "http://0.0.0.0:9090");
    assert_eq!(addr_before, addr_during);
    assert_eq!(addr_during, addr_after);
}

#[tokio::test]
async fn full_lifecycle_start_stop_wait() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    assert!(!server.is_running());

    server.start().await.unwrap();
    assert!(server.is_running());

    server.stop().await.unwrap();
    assert!(!server.is_running());

    // wait after stop is safe
    server.wait().await.unwrap();
    assert!(!server.is_running());
}

#[tokio::test]
async fn double_stop_is_safe() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    server.stop().await.unwrap();
    // Second stop should not panic or error
    server.stop().await.unwrap();
}

#[tokio::test]
async fn restart_after_stop() {
    let mut server = MCPServer::new(MCPServerConfig::default());
    server.start().await.unwrap();
    assert!(server.is_running());
    server.stop().await.unwrap();
    assert!(!server.is_running());

    // Restart should work
    server.start().await.unwrap();
    assert!(server.is_running());
    server.stop().await.unwrap();
}

// ---- TransportKind edge cases ----

#[test]
fn transport_kind_from_str_empty_string_is_error() {
    assert!("".parse::<TransportKind>().is_err());
}

#[test]
fn parse_transport_error_display() {
    let err = ParseTransportError("bad".to_string());
    assert_eq!(err.to_string(), "unknown transport: \"bad\"");
}

#[test]
fn transport_kind_clone_and_copy() {
    let t = TransportKind::Sse;
    let t2 = t; // Copy
    let t3 = t;
    assert_eq!(t, t2);
    assert_eq!(t, t3);
}

// ---- FactoryError tests ----

#[test]
fn factory_error_display() {
    let e1 = FactoryError::ResourceNotFound("foo".into());
    assert_eq!(e1.to_string(), "Resource not found: foo");

    let e2 = FactoryError::UnsupportedScheme("bar".into());
    assert_eq!(e2.to_string(), "Unsupported URI scheme: bar");

    let e3 = FactoryError::Other("something".into());
    assert_eq!(e3.to_string(), "something");
}

#[test]
fn with_params_falls_back_to_stdio_for_unknown_transport() {
    let server = MCPServer::with_params("test", "invalid-transport", "1.2.3.4", 5555);
    assert_eq!(server.transport(), TransportKind::Stdio);
    assert_eq!(server.address(), "stdio");
}

// ---- ServerHandler / McpHandler tests ----

fn make_test_handler() -> ServerHandler {
    use std::pin::Pin;
    let list_tools: Arc<dyn Fn() -> Vec<Tool> + Send + Sync> = Arc::new(|| {
        vec![Tool {
            output_schema: None,
            name: "test.echo".into(),
            description: "Echo test".into(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: None,
            meta: None,
        }]
    });
    let call_tool: CallToolHandler = Arc::new(|name, args, _extra| {
        Box::pin(async move {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("no text");
            CallToolResult::new(
                vec![TextContent::new(format!(
                    "{{\"name\":\"{name}\",\"text\":\"{text}\"}}"
                ))],
                false,
            )
        }) as Pin<Box<dyn std::future::Future<Output = CallToolResult> + Send>>
    });
    ServerHandler {
        session_registry: None,
        list_tools,
        call_tool,
        list_resources: None,
        read_resource: None,
        resource_access: None,
        multi_round: None,
        list_resource_templates: None,
        init_options: InitializationOptions {
            server_name: "test-server".into(),
            server_version: "1.0.0".into(),
            capabilities: ServerCapabilities {
                tools: Some(ToolsCapability { list_changed: true }),
                resources: None,
                extensions: None,
            },
        },
        cancel_handler: None,
    }
}

#[tokio::test]
async fn stdio_handles_stateless_discovery_and_tool_calls() {
    use rmcp::model::{
        CallToolResult, ClientCapabilities, DiscoverResult, Implementation, ProtocolVersion,
        RequestMetaObject, ResultType,
    };
    use serde_json::{json, Value};

    let mut meta = RequestMetaObject::new();
    meta.set_protocol_version(ProtocolVersion::V_2026_07_28);
    meta.set_client_info(Implementation::new("stdio-client", "1.0.0"));
    meta.set_client_capabilities(ClientCapabilities::default());
    let requests = [
        json!({"jsonrpc":"2.0", "id":1, "method":"server/discover", "params":{"_meta":meta}}),
        json!({"jsonrpc":"2.0", "id":2, "method":"tools/call", "params":{
            "name":"test.echo", "arguments":{"text":"Hello"}, "_meta":meta
        }}),
        json!({"jsonrpc":"2.0", "id":3, "method":"tools/list", "params":{}}),
        json!({"jsonrpc":"2.0", "id":4, "method":"tools/call", "params":{
            "name":"test.echo", "requestState":"replay", "_meta":meta
        }}),
    ];
    let input: String = requests
        .iter()
        .map(|request| format!("{request}\n"))
        .collect();
    let mut output = Vec::new();
    super::super::transport::TransportManager::new(None)
        .run_stdio_with_io(input.as_bytes(), &mut output, &make_test_handler())
        .await
        .unwrap();

    let replies: std::collections::HashMap<u64, Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| {
            let response: Value = serde_json::from_str(line).unwrap();
            (response["id"].as_u64().unwrap(), response)
        })
        .collect();
    assert_eq!(replies.len(), 4);
    let discovery: DiscoverResult = serde_json::from_value(replies[&1]["result"].clone()).unwrap();
    assert!(discovery
        .supported_versions
        .contains(&ProtocolVersion::V_2026_07_28));
    assert_eq!(discovery.server_info().unwrap().name, "test-server");
    let result: CallToolResult = serde_json::from_value(replies[&2]["result"].clone()).unwrap();
    assert_eq!(result.result_type, Some(ResultType::COMPLETE));
    assert_eq!(result.is_error, Some(false));
    assert_eq!(replies[&3]["error"]["code"], -32602);
    assert_eq!(replies[&4]["error"]["code"], -32602);
}

#[tokio::test]
async fn stdio_dispatches_and_preserves_multi_round_results() {
    use crate::mcp::multi_round::{InputRequests, MultiRound, MultiRoundOutcome};
    use crate::mcp::server::transport::McpHandler;
    use serde_json::{json, Value};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut handler = make_test_handler();
    handler.multi_round = Some(Arc::new(MultiRoundRuntime::new(MultiRound::new(
        |method, name| method == "tools/call" && name == "test.echo",
        |context| async move {
            assert_eq!(context.method, "tools/call");
            if context.round < 2 {
                return Ok(MultiRoundOutcome::InputRequired {
                    input_requests: InputRequests::new(),
                    state: json!(context.round + 1),
                });
            }
            assert_eq!(context.state, 2);
            Ok(MultiRoundOutcome::Proceed {
                arguments: Some(json!({"text":"complete"})),
            })
        },
    ))));
    let legacy = handler
        .handle_message(json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"unselected", "arguments":{"text":"legacy"}}
        }))
        .await
        .unwrap();
    assert_eq!(legacy["result"]["isError"], false);
    assert!(legacy["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("legacy"));
    let (client, server) = tokio::io::duplex(4096);
    let (server_input, server_output) = tokio::io::split(server);
    let server_task = tokio::spawn(async move {
        super::super::transport::TransportManager::new(None)
            .run_stdio_with_io(server_input, server_output, &handler)
            .await
            .unwrap();
    });
    let (client_input, mut client_output) = tokio::io::split(client);
    let mut replies = BufReader::new(client_input).lines();

    let mut params = json!({
        "name":"test.echo", "arguments":{"text":"initial"}, "_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}
        }
    });
    for id in 1..=3 {
        let request = json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":params});
        client_output
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        client_output.flush().await.unwrap();
        let line = tokio::time::timeout(std::time::Duration::from_secs(2), replies.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        if id < 3 {
            assert_eq!(
                response["result"]["resultType"], "input_required",
                "{response}"
            );
            params["requestState"] = response["result"]["requestState"].clone();
        } else {
            assert_eq!(response["result"]["resultType"], "complete", "{response}");
            let output: Value =
                serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(output["text"], "complete");
        }
    }
    client_output.shutdown().await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn handler_initialize_returns_capabilities() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        )
        .await
        .unwrap();
    assert_eq!(resp["id"], 1);
    assert!(resp.get("result").is_some());
    assert!(resp.get("error").is_none());
    assert_eq!(resp["result"]["serverInfo"]["name"], "test-server");
}

#[tokio::test]
async fn handler_tools_list_returns_tools() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        )
        .await
        .unwrap();
    assert_eq!(resp["result"]["tools"][0]["name"], "test.echo");
}

#[tokio::test]
async fn handler_tools_call_success() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(serde_json::json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"test.echo","arguments":{"text":"hello"}}
        }))
        .await
        .unwrap();
    assert_eq!(resp["result"]["isError"], false);
    assert!(resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("hello"));
}

#[tokio::test]
async fn test_custom_tool_results_preserve_metadata_and_legacy_text() {
    use crate::mcp::server::transport::McpHandler;
    let mut handler = make_test_handler();
    handler.call_tool = Arc::new(|_, _, _| {
        Box::pin(async {
            let mut result = CallToolResult::new(vec![TextContent::new(r#"{"count":1}"#)], false)
                .with_structured_content(None);
            result.meta = Some(serde_json::json!({"traceparent":"trace-token"}));
            result
        })
    });
    for version in ["2024-11-05", "2025-03-26", "2025-06-18"] {
        let response = handler
            .handle_message(serde_json::json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"test.echo", "arguments":{},
                    "_meta":{"mcpProtocolVersion":version}}
            }))
            .await
            .unwrap();
        let result = &response["result"];
        assert_eq!(result["content"][0]["text"], r#"{"count":1}"#);
        assert_eq!(result["_meta"]["traceparent"], "trace-token");
        assert_eq!(
            result.get("structuredContent").is_some(),
            version == "2025-06-18"
        );
    }
}

#[tokio::test]
async fn test_structured_negotiation_is_scoped_to_each_live_session() {
    use crate::mcp::server::session::{McpSession, OutboundSink, SessionError, SessionRegistry};
    use crate::mcp::server::transport::McpHandler;
    struct NullSink;
    #[async_trait::async_trait]
    impl OutboundSink for NullSink {
        async fn send(&self, _: Value) -> Result<(), SessionError> {
            Ok(())
        }
    }
    let registry = Arc::new(SessionRegistry::new());
    let mut handler = make_test_handler();
    handler.session_registry = Some(registry.clone());
    for (id, version) in [("legacy", "2025-03-26"), ("modern", "2025-06-18")] {
        registry.insert(Arc::new(McpSession::new(id, Arc::new(NullSink))));
        handler
            .handle_message(serde_json::json!({
                "jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
                    "protocolVersion":version, "capabilities":{}, "_meta":{"sessionId":id}}
            }))
            .await
            .unwrap();
    }
    assert!(!handler.supports_structured_results(&serde_json::json!({
        "params":{"_meta":{"sessionId":"legacy"}}
    })));
    assert!(handler.supports_structured_results(&serde_json::json!({
        "params":{"_meta":{"sessionId":"modern"}}
    })));
    registry.remove("modern");
    assert!(!handler.supports_structured_results(&serde_json::json!({
        "params":{"_meta":{"sessionId":"modern"}}
    })));
}

#[tokio::test]
async fn test_initialize_negotiates_supported_protocol_versions() {
    use crate::mcp::server::transport::McpHandler;
    let handler = make_test_handler();
    for (requested, expected) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-06-18"),
        ("2099-01-01", "2025-06-18"),
    ] {
        let response = handler
            .handle_message(serde_json::json!({
                "jsonrpc":"2.0", "id":1, "method":"initialize",
                "params":{"protocolVersion":requested,"capabilities":{}}
            }))
            .await
            .unwrap();
        assert_eq!(response["result"]["protocolVersion"], expected);
    }
}

#[tokio::test]
async fn test_tool_output_schema_is_version_gated_and_metadata_preserved() {
    use crate::mcp::server::transport::McpHandler;
    let mut handler = make_test_handler();
    let mut tool = (handler.list_tools)().remove(0);
    tool.output_schema = Some(serde_json::json!({"type":"object"}));
    tool.meta = Some(serde_json::json!({"custom":"metadata"}));
    handler.list_tools = Arc::new(move || vec![tool.clone()]);
    for version in ["2024-11-05", "2025-03-26", "2025-06-18"] {
        let response = handler
            .handle_message(serde_json::json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/list",
                "params":{"_meta":{"mcpProtocolVersion":version}}
            }))
            .await
            .unwrap();
        let tool = &response["result"]["tools"][0];
        assert_eq!(tool["_meta"]["custom"], "metadata");
        assert_eq!(tool.get("outputSchema").is_some(), version == "2025-06-18");
    }
}

#[tokio::test]
async fn test_handler_rejects_malformed_envelopes_and_object_params() {
    use crate::mcp::server::transport::McpHandler;
    let handler = make_test_handler();
    for (request, code, expected_id) in [
        (
            serde_json::json!({"jsonrpc":"1.0","id":1,"method":"tools/list"}),
            -32600,
            serde_json::json!(1),
        ),
        (
            serde_json::json!({"jsonrpc":"2.0","id":{},"method":"tools/list"}),
            -32600,
            Value::Null,
        ),
        (
            serde_json::json!({"jsonrpc":"2.0","id":null,"method":"tools/list"}),
            -32600,
            Value::Null,
        ),
        (
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":[]}),
            -32602,
            serde_json::json!(2),
        ),
        (
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":[]}),
            -32602,
            serde_json::json!(3),
        ),
    ] {
        let response = handler.handle_message(request).await.unwrap();
        assert_eq!(response["error"]["code"], code);
        assert_eq!(response["id"], expected_id);
        assert!(response.get("result").is_none());
    }
    assert!(handler
        .handle_message(serde_json::json!({
            "jsonrpc":"2.0", "method":"notifications/initialized", "params":[]
        }))
        .await
        .is_none());
}

#[tokio::test]
async fn handler_unknown_method_returns_error() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(serde_json::json!({"jsonrpc":"2.0","id":4,"method":"foo/bar","params":{}}))
        .await
        .unwrap();
    // Must be a top-level "error", NOT nested in "result"
    assert!(
        resp.get("error").is_some(),
        "expected top-level 'error' key"
    );
    assert!(resp.get("result").is_none(), "must not have 'result' key");
    assert_eq!(resp["error"]["code"], -32601);
}

#[tokio::test]
async fn handler_missing_method_returns_invalid_request() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(serde_json::json!({"jsonrpc":"2.0","id":5}))
        .await
        .unwrap();
    assert!(resp.get("error").is_some());
    assert_eq!(resp["error"]["code"], -32600);
}

#[tokio::test]
async fn handler_tools_call_missing_name_returns_error() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(serde_json::json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"arguments":{}}
        }))
        .await
        .unwrap();
    assert!(resp.get("error").is_some());
    assert_eq!(resp["error"]["code"], -32602);
}

#[tokio::test]
async fn handler_notification_returns_none() {
    use crate::mcp::server::transport::McpHandler;
    let h = make_test_handler();
    let resp = h
        .handle_message(serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    assert!(resp.is_none());
}

#[tokio::test]
async fn cancelled_notification_invokes_cancel_handler() {
    use crate::mcp::server::transport::McpHandler;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let counter = Arc::new(AtomicUsize::new(0));
    let last_key = Arc::new(std::sync::Mutex::new(String::new()));
    let c = Arc::clone(&counter);
    let k = Arc::clone(&last_key);
    let h = make_test_handler().with_cancel_handler(Arc::new(move |key: &str| {
        c.fetch_add(1, Ordering::SeqCst);
        let mut guard = k.lock().unwrap();
        *guard = key.to_string();
    }));
    let resp = h
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": "req-42"}
        }))
        .await;
    assert!(resp.is_none());
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    assert_eq!(last_key.lock().unwrap().as_str(), "req-42");
}
