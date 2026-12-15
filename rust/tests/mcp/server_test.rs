//! Integration tests for the MCP server module.

use apcore::module::ModuleAnnotations;
use apcore::registry::ModuleDescriptor;
use apcore_kit::mcp::server::factory::MCPServerFactory;
use apcore_kit::mcp::server::server::{MCPServer, MCPServerConfig};
use serde_json::{json, Value};
use std::collections::HashMap;

// ---- MCPServer construction -------------------------------------------------

#[test]
fn mcp_server_constructs_with_default_config() {
    let server = MCPServer::new(MCPServerConfig {
        name: "test-server".to_string(),
        ..Default::default()
    });
    assert!(!server.has_tool_handlers());
    assert!(!server.has_resource_handlers());
}

// ---- MCPServerFactory::build_tool ------------------------------------------

fn make_descriptor(module_id: &str) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: "test module".to_string(),
        documentation: None,
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"}
            }
        }),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[test]
fn factory_builds_tool_from_descriptor() {
    let factory = MCPServerFactory::new();
    let desc = make_descriptor("math.add");
    let tool = factory.build_tool(&desc, "Add two numbers", None).unwrap();
    assert_eq!(tool.name, "math.add");
    assert_eq!(tool.description, "Add two numbers");
    assert_eq!(tool.input_schema["type"], "object");
}

#[test]
fn factory_rejects_reserved_module_id() {
    let factory = MCPServerFactory::new();
    let desc = make_descriptor("__apcore_task_submit");
    let result = factory.build_tool(&desc, "reserved", None);
    assert!(
        result.is_err(),
        "__apcore_* module IDs must be rejected by factory"
    );
}

#[test]
fn factory_build_tool_with_name_override() {
    let factory = MCPServerFactory::new();
    let desc = make_descriptor("internal.id");
    let tool = factory
        .build_tool(&desc, "description", Some("public_name"))
        .unwrap();
    assert_eq!(tool.name, "public_name");
}

#[test]
fn factory_build_tool_with_registry_uses_schema_converter() {
    // [D11-011] build_tool_with_registry uses local SchemaConverter.
    let factory = MCPServerFactory::new();
    let desc = make_descriptor("test.module");
    let tool = factory
        .build_tool_with_registry(&desc, "description", None, None)
        .unwrap();
    assert_eq!(tool.input_schema["type"], "object");
    assert!(tool.input_schema.get("properties").is_some());
}

// ---- MCPServerFactory::create_server name validation [D10-002] -------------

#[test]
fn factory_create_server_rejects_empty_name() {
    // [D10-002] Spec mandates `name` must be a non-empty string of at
    // most 255 chars. An empty name must return InvalidName(0).
    use apcore_kit::mcp::server::server::FactoryError;
    let factory = MCPServerFactory::new();
    let result = factory.create_server("", "1.0.0");
    match result {
        Ok(_) => panic!("empty name must be rejected"),
        Err(FactoryError::InvalidName(0)) => {}
        Err(other) => panic!("expected InvalidName(0), got {other:?}"),
    }
}

#[test]
fn factory_create_server_rejects_name_over_255_chars() {
    // [D10-002] Spec mandates `name` must be a non-empty string of at
    // most 255 chars. A 256-char name must return InvalidName(256).
    use apcore_kit::mcp::server::server::FactoryError;
    let factory = MCPServerFactory::new();
    let long = "x".repeat(256);
    let result = factory.create_server(&long, "1.0.0");
    match result {
        Ok(_) => panic!("256-char name must be rejected"),
        Err(FactoryError::InvalidName(256)) => {}
        Err(other) => panic!("expected InvalidName(256), got {other:?}"),
    }
}

#[test]
fn factory_create_server_accepts_valid_name_at_boundary() {
    // 255 chars is the upper bound and must be accepted.
    let factory = MCPServerFactory::new();
    let name = "y".repeat(255);
    assert!(
        factory.create_server(&name, "1.0.0").is_ok(),
        "255-char name should be accepted"
    );
}

// ---- H-3: async_serve mounts /mcp ------------------------------------------

use apcore::context::Context;
use apcore::executor::Executor;
use apcore::module::Module;
use apcore::registry::registry::Registry;
use apcore::{Authorizer, GovernedConfig, InMemoryAuditSink};
use apcore_kit::config::{ACLAuthorizer, ACLRule, ACL};
use apcore_kit::mcp::{async_serve, AsyncServeConfig};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use std::sync::Arc;
use tower::ServiceExt;

#[derive(Debug)]
struct AddModule;

#[async_trait]
impl Module for AddModule {
    fn input_schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}})
    }
    fn output_schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &str {
        "Add two numbers"
    }
    async fn execute(
        &self,
        inputs: serde_json::Value,
        _ctx: &Context<serde_json::Value>,
    ) -> Result<serde_json::Value, apcore::errors::ModuleError> {
        let a = inputs.get("a").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let b = inputs.get("b").and_then(|v| v.as_f64()).unwrap_or(0.0);
        Ok(json!({"sum": a + b}))
    }
}

fn build_entry_with_add(authorizer: Arc<dyn Authorizer>) -> Arc<apcore::entry::BoundEntry> {
    let registry = Arc::new(Registry::new());
    let descriptor = ModuleDescriptor {
        module_id: "math.add".to_string(),
        name: None,
        description: "Add two numbers".to_string(),
        documentation: Some("Adds two numbers.".into()),
        input_schema: json!({"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("math.add", Box::new(AddModule), descriptor)
        .expect("register math.add");
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(authorizer);
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    crate::fixture_remote_entry(
        registry.clone(),
        Executor::in_memory_governed(registry, governance),
    )
}

fn reader_authorizer() -> Arc<dyn Authorizer> {
    let mut allow = ACLRule::new(vec!["@external".into()], vec!["math.add".into()], "allow");
    allow.conditions = Some(json!({ "roles": ["reader"] }));
    Arc::new(ACLAuthorizer::new(ACL::new(vec![allow], "deny", None)))
}

struct ReaderAuthenticator;

#[async_trait]
impl apcore_kit::mcp::Authenticator for ReaderAuthenticator {
    async fn authenticate(&self, headers: &HashMap<String, String>) -> Option<apcore::Identity> {
        (headers.get("authorization")?.as_str() == "Bearer reader-token").then(|| {
            apcore::Identity::new(
                "reader".into(),
                "user".into(),
                vec!["reader".into()],
                HashMap::new(),
            )
        })
    }
}

#[tokio::test]
async fn async_serve_router_serves_mcp_tools_list() {
    // [H-3] The Router returned by async_serve must mount `/mcp` and serve
    // real MCP traffic (tools/list), not just /health, /metrics, /usage.
    let entry = build_entry_with_add(reader_authorizer());
    let app = async_serve(
        entry,
        AsyncServeConfig {
            name: "h3-test".to_string(),
            authenticator: Some(Arc::new(ReaderAuthenticator)),
            ..Default::default()
        },
    )
    .await
    .expect("async_serve should build a router");

    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    });
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("authorization", "Bearer reader-token")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "/mcp POST must return 200"
    );

    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let resp: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = resp["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(
        names.contains(&"math.add"),
        "math.add must be listed; got {names:?}"
    );
}

#[tokio::test]
async fn async_serve_router_still_serves_health() {
    // [H-3] Regression: the /health endpoint must remain available after
    // switching from health_metrics_router() to build_streamable_http_app().
    let entry = build_entry_with_add(reader_authorizer());
    let app = async_serve(
        entry,
        AsyncServeConfig {
            name: "h3-health".to_string(),
            authenticator: Some(Arc::new(ReaderAuthenticator)),
            ..Default::default()
        },
    )
    .await
    .expect("async_serve should build a router");

    let request = Request::builder()
        .method("GET")
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "/health must return 200");
}

#[tokio::test]
async fn streamable_http_exposes_the_sdk_stateless_protocol() {
    struct Auth;

    #[async_trait::async_trait]
    impl apcore_kit::mcp::auth::protocol::Authenticator for Auth {
        async fn authenticate(
            &self,
            headers: &HashMap<String, String>,
        ) -> Option<apcore::Identity> {
            let role = headers.get("x-test-role")?.clone();
            Some(apcore::Identity::new(
                role.clone(),
                "user".into(),
                vec![role],
                HashMap::new(),
            ))
        }
    }

    let entry = build_entry_with_add(reader_authorizer());
    let app = async_serve(
        entry,
        AsyncServeConfig {
            name: "stateless-app".to_owned(),
            authenticator: Some(Arc::new(Auth)),
            require_auth: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let latest = rmcp::model::ProtocolVersion::V_2026_07_28;
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": latest,
        "io.modelcontextprotocol/clientInfo": {"name":"test-client","version":"1.0.0"},
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let send_with_version = |method: &'static str,
                             header: &'static str,
                             tool: Option<&str>,
                             mut params: Value,
                             role: &'static str,
                             version: Option<&str>| {
        let app = app.clone();
        params["_meta"] = meta.clone();
        let mut builder = Request::post("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-method", header)
            .header("x-test-role", role);
        if let Some(version) = version {
            builder = builder.header("mcp-protocol-version", version);
            params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!(version);
        }
        if let Some(tool) = tool {
            builder = builder.header("mcp-name", tool);
        }
        let request = builder
            .body(Body::from(
                json!({
                    "jsonrpc":"2.0", "id":1, "method":method, "params":params
                })
                .to_string(),
            ))
            .unwrap();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            assert!(!response.headers().contains_key("mcp-session-id"));
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let send = |method, header, tool, params, role| {
        send_with_version(method, header, tool, params, role, Some(latest.as_str()))
    };

    let (status, body) = send(
        "server/discover",
        "server/discover",
        None,
        json!({}),
        "reader",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let discovery: rmcp::model::DiscoverResult =
        serde_json::from_value(body["result"].clone()).unwrap();
    assert!(discovery.supported_versions.contains(&latest));
    assert_eq!(discovery.server_info().unwrap().name, "stateless-app");

    let (_, body) = send("tools/list", "tools/list", None, json!({}), "observer").await;
    let tools: rmcp::model::ListToolsResult =
        serde_json::from_value(body["result"].clone()).unwrap();
    assert!(tools
        .tools
        .iter()
        .all(|tool| tool.description.as_deref() != Some("Add two numbers")));

    let (_, body) = send("tools/list", "tools/list", None, json!({}), "reader").await;
    let tools: rmcp::model::ListToolsResult =
        serde_json::from_value(body["result"].clone()).unwrap();
    let name = tools
        .tools
        .iter()
        .find(|tool| tool.description.as_deref() == Some("Add two numbers"))
        .unwrap()
        .name
        .as_ref();
    let (_, body) = send(
        "tools/call",
        "tools/call",
        Some(name),
        json!({"name":name,"arguments":{"a":2,"b":3}}),
        "reader",
    )
    .await;
    assert_eq!(body["result"]["resultType"], "complete", "{body}");
    assert_eq!(body["result"]["isError"], false, "{body}");
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    let result: Value = serde_json::from_str(text).unwrap();
    assert_eq!(result["sum"].as_f64(), Some(5.0));

    let (status, body) = send("tools/list", "tools/call", None, json!({}), "reader").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], -32020);

    let (status, body) =
        send_with_version("tools/list", "tools/list", None, json!({}), "reader", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], -32020);

    let (status, body) = send_with_version(
        "tools/list",
        "tools/list",
        None,
        json!({}),
        "reader",
        Some("2099-01-01"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], -32022);

    for (origin, expected) in [
        ("http://localhost", StatusCode::OK),
        ("http://localhost:8080", StatusCode::FORBIDDEN),
    ] {
        let request = Request::post("/mcp")
            .header("host", "localhost")
            .header("origin", origin)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-method", "tools/list")
            .header("mcp-protocol-version", latest.as_str())
            .header("x-test-role", "reader")
            .body(Body::from(
                json!({"jsonrpc":"2.0", "id":1, "method":"tools/list", "params":{"_meta":meta}})
                    .to_string(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            expected
        );
    }
}

#[tokio::test]
async fn live_multi_round_tool_and_resource_are_single_use_and_bound_to_the_caller() {
    use apcore_kit::mcp::multi_round::{MultiRound, MultiRoundOutcome};
    use apcore_kit::mcp::{APCoreMCP, AsyncServeOptions};
    use http_body_util::{BodyExt, Full};
    use hyper_util::{client::legacy::Client, rt::TokioExecutor};
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Auth;

    #[async_trait]
    impl apcore_kit::mcp::Authenticator for Auth {
        async fn authenticate(
            &self,
            headers: &HashMap<String, String>,
        ) -> Option<apcore::Identity> {
            let user = headers.get("x-test-user")?.clone();
            let role = if user == "blocked" {
                "observer"
            } else {
                "reader"
            };
            Some(apcore::Identity::new(
                user,
                "user".into(),
                vec![role.into()],
                HashMap::new(),
            ))
        }
    }

    let calls = Arc::new(AtomicU32::new(0));
    let observed = calls.clone();
    let multi_round = MultiRound::new(
        |method, name| {
            matches!(
                (method, name),
                ("tools/call", "math.add") | ("resources/read", "docs://math.add")
            )
        },
        move |round| {
            let observed = observed.clone();
            async move {
                observed.fetch_add(1, Ordering::Relaxed);
                let answer = round
                    .input_responses
                    .get("answer")
                    .and_then(|answer| answer["content"]["amount"].as_i64());
                match round.round {
                    0 | 1 => Ok(MultiRoundOutcome::InputRequired {
                        input_requests: serde_json::from_value(json!({"answer":{
                            "method":"elicitation/create", "params":{
                                "mode":"form", "message":"Choose amount", "requestedSchema":{
                                    "type":"object", "properties":{"amount":{"type":"integer"}},
                                    "required":["amount"]
                                }
                            }
                        }}))
                        .unwrap(),
                        state: json!(
                            round.state.as_i64().unwrap_or_default() + answer.unwrap_or_default()
                        ),
                    }),
                    _ if round.method == "tools/call" => Ok(MultiRoundOutcome::Proceed {
                        arguments: Some(json!({"a": round.state, "b": answer})),
                    }),
                    _ => Ok(MultiRoundOutcome::Proceed { arguments: None }),
                }
            }
        },
    );
    let entry = build_entry_with_add(reader_authorizer());
    let app = APCoreMCP::builder()
        .backend(entry)
        .authenticator(Auth)
        .multi_round(multi_round)
        .build_async()
        .await
        .unwrap()
        .async_serve(AsyncServeOptions::default())
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::builder(TokioExecutor::new()).build_http();
    let legacy_request = Request::post(&url)
        .header("content-type", "application/json")
        .header("x-test-user", "first")
        .body(Full::new(hyper::body::Bytes::from(
            json!({
                "jsonrpc":"2.0", "id":99, "method":"tools/call",
                "params":{"name":"math.add", "arguments":{"a":1,"b":1},
                    "_meta":{"mcpProtocolVersion":"2026-07-28"}}
            })
            .to_string(),
        )))
        .unwrap();
    let response = client.request(legacy_request).await.unwrap();
    let legacy: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(legacy["error"]["code"], -32602, "{legacy}");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let send = |id, method: &'static str, mut params: Value, user: &'static str, capability| {
        params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2026-07-28");
        params["_meta"]["io.modelcontextprotocol/clientCapabilities"] = if capability {
            json!({"elicitation":{}})
        } else {
            json!({})
        };
        let name = params
            .get("name")
            .or_else(|| params.get("uri"))
            .unwrap()
            .as_str()
            .unwrap();
        let request = Request::post(&url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method)
            .header("mcp-name", name)
            .header("x-test-user", user)
            .body(Full::new(hyper::body::Bytes::from(
                json!({
                    "jsonrpc":"2.0", "id":id, "method":method, "params":params
                })
                .to_string(),
            )))
            .unwrap();
        let client = client.clone();
        async move {
            let response = client.request(request).await.unwrap();
            assert!(!response.headers().contains_key("mcp-session-id"));
            serde_json::from_slice::<Value>(
                &response.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap()
        }
    };
    let original = json!({"name":"math.add", "arguments":{"a":1,"b":1}, "_meta":{"apcore":{"version":"1.0.0"}}});
    let denied = send(1, "tools/call", original.clone(), "blocked", true).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let unsupported = send(2, "tools/call", original.clone(), "first", false).await;
    assert_eq!(unsupported["error"]["code"], -32602, "{unsupported}");
    let initial = send(3, "tools/call", original.clone(), "first", true).await;
    let first: rmcp::model::InputRequiredResult =
        serde_json::from_value(initial["result"].clone()).unwrap();
    let retry = |mut params: Value, challenge: rmcp::model::InputRequiredResult, answer| {
        params["requestState"] = json!(challenge.request_state.unwrap());
        params["inputResponses"] =
            json!({"answer":{"action":"accept", "content":{"amount":answer}}});
        params
    };
    let resume = retry(original.clone(), first, 4);
    let wrong_caller = send(4, "tools/call", resume.clone(), "second", true).await;
    assert_eq!(wrong_caller["error"]["code"], -32602, "{wrong_caller}");
    let mut wrong_args = resume.clone();
    wrong_args["arguments"]["a"] = json!(2);
    let wrong_args = send(5, "tools/call", wrong_args, "first", true).await;
    assert_eq!(wrong_args["error"]["code"], -32602, "{wrong_args}");
    let mut wrong_version = resume.clone();
    wrong_version["_meta"]["apcore"]["version"] = json!("2.0.0");
    let wrong_version = send(6, "tools/call", wrong_version, "first", true).await;
    assert_eq!(wrong_version["error"]["code"], -32602, "{wrong_version}");
    let cross_method = send(
        7,
        "resources/read",
        json!({
            "uri": "docs://math.add", "requestState": resume["requestState"],
            "inputResponses": resume["inputResponses"],
        }),
        "first",
        true,
    )
    .await;
    assert_eq!(cross_method["error"]["code"], -32602, "{cross_method}");
    let mut malformed = resume.clone();
    malformed["inputResponses"]["answer"] =
        json!({"action":"accept", "content":{"amount":"invalid"}});
    let malformed = send(8, "tools/call", malformed, "first", true).await;
    assert_eq!(malformed["error"]["code"], -32602, "{malformed}");
    let (reply, concurrent_replay) = tokio::join!(
        send(9, "tools/call", resume.clone(), "first", true),
        send(10, "tools/call", resume, "first", true),
    );
    let (accepted, rejected) = if reply.get("result").is_some() {
        (reply, concurrent_replay)
    } else {
        (concurrent_replay, reply)
    };
    assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
    let final_params = retry(
        original,
        serde_json::from_value(accepted["result"].clone()).unwrap(),
        9,
    );
    let complete = send(11, "tools/call", final_params, "first", true).await;
    assert_eq!(complete["result"]["resultType"], "complete", "{complete}");
    let text: Value =
        serde_json::from_str(complete["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["sum"].as_f64(), Some(13.0), "{complete}");
    assert_eq!(calls.load(Ordering::Relaxed), 4);

    let read = json!({"uri":"docs://math.add"});
    let initial = send(12, "resources/read", read.clone(), "first", true).await;
    let first = retry(
        read.clone(),
        serde_json::from_value(initial["result"].clone()).unwrap(),
        1,
    );
    let next = send(13, "resources/read", first, "first", true).await;
    let last = retry(
        read,
        serde_json::from_value(next["result"].clone()).unwrap(),
        2,
    );
    let complete = send(14, "resources/read", last, "first", true).await;
    assert_eq!(complete["result"]["resultType"], "complete", "{complete}");
    assert_eq!(
        complete["result"]["contents"][0]["text"], "Adds two numbers.",
        "{complete}"
    );
    server.abort();
}
