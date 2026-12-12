use super::*;
use serde_json::json;
use std::sync::Arc;

// ---- Task 1: Executor trait tests ----

/// A mock executor for testing. Returns `inputs` as the result.
struct MockExecutor;

#[async_trait]
impl Executor for MockExecutor {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(json!({ "module": module_id, "echo": inputs }))
    }
}

/// A mock executor that supports streaming and validation.
struct FullMockExecutor;

#[async_trait]
impl Executor for FullMockExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(inputs.clone())
    }

    fn stream(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<StreamResult> {
        let chunks = vec![Ok(json!({"a": 1})), Ok(json!({"b": 2}))];
        Some(Box::pin(tokio_stream::iter(chunks)))
    }

    fn validate(
        &self,
        _module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
    ) -> Option<ValidationResult> {
        // If inputs has "invalid" key, return invalid
        if inputs.get("invalid").is_some() {
            Some(ValidationResult {
                valid: false,
                errors: vec![ValidationError {
                    field: Some("invalid".to_string()),
                    message: "field is not allowed".to_string(),
                    errors: vec![],
                }],
                requires_approval: false,
            })
        } else {
            Some(ValidationResult {
                valid: true,
                errors: vec![],
                requires_approval: false,
            })
        }
    }
}

#[tokio::test]
async fn test_mock_executor_call_async() {
    let executor = MockExecutor;
    let result = executor
        .call_async("test.module", &json!({"key": "value"}), None, None)
        .await
        .unwrap();
    assert_eq!(result["module"], "test.module");
    assert_eq!(result["echo"]["key"], "value");
}

#[test]
fn test_mock_executor_stream_none() {
    let executor = MockExecutor;
    let stream = executor.stream("test.module", &json!({}), None, None);
    assert!(stream.is_none());
}

#[test]
fn test_mock_executor_stream_some() {
    let executor = FullMockExecutor;
    let stream = executor.stream("test.module", &json!({}), None, None);
    assert!(stream.is_some());
}

#[tokio::test]
async fn test_mock_executor_stream_yields_chunks() {
    use tokio_stream::StreamExt;

    let executor = FullMockExecutor;
    let mut stream = executor
        .stream("test.module", &json!({}), None, None)
        .unwrap();

    let chunk1 = stream.next().await.unwrap().unwrap();
    assert_eq!(chunk1, json!({"a": 1}));

    let chunk2 = stream.next().await.unwrap().unwrap();
    assert_eq!(chunk2, json!({"b": 2}));

    assert!(stream.next().await.is_none());
}

#[test]
fn test_mock_executor_validate_none() {
    let executor = MockExecutor;
    let result = executor.validate("test.module", &json!({}), None);
    assert!(result.is_none());
}

#[test]
fn test_mock_executor_validate_valid() {
    let executor = FullMockExecutor;
    let result = executor
        .validate("test.module", &json!({"name": "ok"}), None)
        .unwrap();
    assert!(result.valid);
    assert!(result.errors.is_empty());
}

#[test]
fn test_mock_executor_validate_invalid() {
    let executor = FullMockExecutor;
    let result = executor
        .validate("test.module", &json!({"invalid": true}), None)
        .unwrap();
    assert!(!result.valid);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].field, Some("invalid".to_string()));
}

#[test]
fn test_executor_is_object_safe() {
    // Compile-time test: Box<dyn Executor> must compile.
    fn _assert_object_safe(_e: Box<dyn Executor>) {}
}

// ---- Task 2: deep_merge tests ----

#[test]
fn test_deep_merge_flat_objects() {
    let base = json!({"a": 1, "b": 2});
    let overlay = json!({"b": 3, "c": 4});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": 1, "b": 3, "c": 4}));
}

#[test]
fn test_deep_merge_nested_objects() {
    let base = json!({"a": {"x": 1, "y": 2}});
    let overlay = json!({"a": {"y": 3, "z": 4}});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": {"x": 1, "y": 3, "z": 4}}));
}

#[test]
fn test_deep_merge_overlay_overwrites_non_object() {
    let base = json!({"a": "string"});
    let overlay = json!({"a": {"nested": true}});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": {"nested": true}}));
}

#[test]
fn test_deep_merge_base_dict_overlay_scalar() {
    let base = json!({"a": {"nested": true}});
    let overlay = json!({"a": "scalar"});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": "scalar"}));
}

#[test]
fn test_deep_merge_empty_base() {
    let base = json!({});
    let overlay = json!({"a": 1});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": 1}));
}

#[test]
fn test_deep_merge_empty_overlay() {
    let base = json!({"a": 1});
    let overlay = json!({});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": 1}));
}

#[test]
fn test_deep_merge_both_empty() {
    let base = json!({});
    let overlay = json!({});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({}));
}

#[test]
fn test_deep_merge_depth_cap() {
    // At depth 32, should do flat merge (overlay wins for conflicting keys)
    let base = json!({"a": {"inner": "base"}});
    let overlay = json!({"a": {"inner": "overlay", "extra": true}});
    let result = deep_merge(&base, &overlay, DEEP_MERGE_MAX_DEPTH);
    // At max depth, the entire overlay value for "a" wins (flat merge of top-level keys)
    assert_eq!(result["a"]["inner"], "overlay");
    assert_eq!(result["a"]["extra"], true);
}

#[test]
fn test_deep_merge_depth_31_still_recurses() {
    // At depth 31 (one below max), recursion still happens
    let base = json!({"a": {"x": 1, "y": 2}});
    let overlay = json!({"a": {"y": 3}});
    let result = deep_merge(&base, &overlay, 31);
    // Should recurse into "a" and merge
    assert_eq!(result, json!({"a": {"x": 1, "y": 3}}));
}

#[test]
fn test_deep_merge_non_object_inputs() {
    // When base is not an object, overlay wins
    let result = deep_merge(&json!("string"), &json!(42), 0);
    assert_eq!(result, json!(42));

    let result = deep_merge(&json!([1, 2]), &json!([3, 4]), 0);
    assert_eq!(result, json!([3, 4]));
}

#[test]
fn test_deep_merge_three_levels_deep() {
    let base = json!({"a": {"b": {"c": 1, "d": 2}}});
    let overlay = json!({"a": {"b": {"d": 3, "e": 4}}});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"a": {"b": {"c": 1, "d": 3, "e": 4}}}));
}

#[test]
fn test_deep_merge_array_not_merged() {
    // Arrays are overwritten, not concatenated
    let base = json!({"items": [1, 2, 3]});
    let overlay = json!({"items": [4, 5]});
    let result = deep_merge(&base, &overlay, 0);
    assert_eq!(result, json!({"items": [4, 5]}));
}

// ---- Task 3: Output formatting tests ----

#[test]
fn test_format_result_default_json() {
    let router = ExecutionRouter::stub();
    let result = router.format_result(&json!({"key": "value"}));
    assert_eq!(result, r#"{"key":"value"}"#);
}

#[test]
fn test_format_result_default_string() {
    let router = ExecutionRouter::stub();
    let result = router.format_result(&json!("hello"));
    assert_eq!(result, r#""hello""#);
}

#[test]
fn test_new_with_formatter_preserves_settings() {
    let formatter: OutputFormatter = Box::new(|val| {
        let obj = val.as_object().unwrap();
        Ok(format!("keys={}", obj.len()))
    });
    let router = ExecutionRouter::new_with_formatter(true, Some(formatter));
    assert!(router.validate_inputs);
    assert!(router.executor.is_none());
    assert_eq!(router.format_result(&json!({"a": 1})), "keys=1");
}

#[test]
fn test_new_with_formatter_none() {
    let router = ExecutionRouter::new_with_formatter(false, None);
    assert!(!router.validate_inputs);
    assert!(router.output_formatter.is_none());
    assert_eq!(router.format_result(&json!(42)), "42");
}

#[test]
fn test_format_result_default_number() {
    let router = ExecutionRouter::stub();
    let result = router.format_result(&json!(42));
    assert_eq!(result, "42");
}

#[test]
fn test_format_result_default_null() {
    let router = ExecutionRouter::stub();
    let result = router.format_result(&Value::Null);
    assert_eq!(result, "null");
}

#[test]
fn test_format_result_custom_formatter() {
    let formatter: OutputFormatter = Box::new(|val| {
        let obj = val.as_object().unwrap();
        Ok(format!("custom: {} keys", obj.len()))
    });
    let router = ExecutionRouter {
        executor: None,
        validate_inputs: false,
        redact_output: false,
        trace: false,
        output_formatter: Some(formatter),
        output_format: OutputFormat::Json,
        tool_schemas: HashMap::new(),
        output_schemas: HashMap::new(),
        async_bridge: None,
        approval_bridge: None,
        cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
        session_registry: Arc::new(SessionRegistry::new()),
    };
    let result = router.format_result(&json!({"a": 1, "b": 2}));
    assert_eq!(result, "custom: 2 keys");
}

#[test]
fn test_format_result_custom_formatter_non_object_ignored() {
    let formatter: OutputFormatter = Box::new(|_val| Ok("should not be called".to_string()));
    let router = ExecutionRouter {
        executor: None,
        validate_inputs: false,
        redact_output: false,
        trace: false,
        output_formatter: Some(formatter),
        output_format: OutputFormat::Json,
        tool_schemas: HashMap::new(),
        output_schemas: HashMap::new(),
        async_bridge: None,
        approval_bridge: None,
        cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
        session_registry: Arc::new(SessionRegistry::new()),
    };
    // Non-object values should fall back to JSON
    assert_eq!(router.format_result(&json!("string")), r#""string""#);
    assert_eq!(router.format_result(&json!(123)), "123");
    assert_eq!(router.format_result(&json!([1, 2])), "[1,2]");
}

#[test]
fn test_format_result_custom_formatter_error_fallback() {
    let formatter: OutputFormatter = Box::new(|_val| Err("formatter exploded".into()));
    let router = ExecutionRouter {
        executor: None,
        validate_inputs: false,
        redact_output: false,
        trace: false,
        output_formatter: Some(formatter),
        output_format: OutputFormat::Json,
        tool_schemas: HashMap::new(),
        output_schemas: HashMap::new(),
        async_bridge: None,
        approval_bridge: None,
        cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
        session_registry: Arc::new(SessionRegistry::new()),
    };
    // Should fall back to JSON when formatter returns an error
    let result = router.format_result(&json!({"key": "value"}));
    assert_eq!(result, r#"{"key":"value"}"#);
}

// ==================================================================
// Task 4: Context construction tests
// ==================================================================

fn make_send_notification() -> (SendNotificationFn, Arc<std::sync::Mutex<Vec<Value>>>) {
    let captured = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let captured_clone = captured.clone();
    let sn: SendNotificationFn = Arc::new(move |val| {
        let captured = captured_clone.clone();
        Box::pin(async move {
            captured.lock().unwrap().push(val);
            Ok(())
        })
    });
    (sn, captured)
}

struct MockSession {
    result: ElicitResult,
}

#[async_trait]
impl SessionHandle for MockSession {
    async fn elicit_form(
        &self,
        _message: &str,
        _requested_schema: &Value,
    ) -> Result<ElicitResult, Box<dyn std::error::Error + Send + Sync>> {
        Ok(self.result.clone())
    }
}

#[allow(dead_code)]
struct FailingSession;

#[async_trait]
impl SessionHandle for FailingSession {
    async fn elicit_form(
        &self,
        _message: &str,
        _requested_schema: &Value,
    ) -> Result<ElicitResult, Box<dyn std::error::Error + Send + Sync>> {
        Err("session error".into())
    }
}

#[test]
fn test_build_context_with_progress_callback() {
    let (sn, _) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok-1".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(data.contains_key(MCP_PROGRESS_KEY));
}

#[test]
fn test_build_context_without_progress() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(!data.contains_key(MCP_PROGRESS_KEY));
}

#[test]
fn test_build_context_with_elicit_callback() {
    let session = Arc::new(MockSession {
        result: ElicitResult {
            action: crate::mcp::helpers::ElicitAction::Accept,
            content: None,
        },
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: Some(session),
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(data.contains_key(MCP_ELICIT_KEY));
}

#[test]
fn test_build_context_without_session() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(!data.contains_key(MCP_ELICIT_KEY));
}

#[test]
fn test_build_context_with_identity() {
    let identity = json!({"id": "user-1", "type": "user"});
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: Some(identity.clone()),
        typed_identity: None,
    };
    let (ctx, _, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert_eq!(ctx["identity"], identity);
}

#[test]
fn test_build_context_without_identity() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (ctx, _, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(ctx.get("identity").is_none());
}

// ==================================================================
// apcore::Context construction and identity propagation tests
// ==================================================================

#[test]
fn test_build_context_creates_apcore_context_anonymous() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(apcore_ctx.identity.is_none());
    assert!(!apcore_ctx.trace_id.is_empty());
}

#[test]
fn test_build_context_creates_apcore_context_with_typed_identity() {
    let identity = apcore::Identity::new(
        "user-42".to_string(),
        "human".to_string(),
        vec!["admin".to_string()],
        Default::default(),
    );
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: Some(identity.clone()),
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let ctx_id = apcore_ctx
        .identity
        .as_ref()
        .expect("identity should be set");
    assert_eq!(ctx_id.id(), "user-42");
    assert_eq!(ctx_id.identity_type(), "human");
    assert_eq!(ctx_id.roles(), vec!["admin"]);
}

#[test]
fn test_build_context_deserializes_json_identity_into_apcore_context() {
    let identity_json = json!({
        "id": "svc-1",
        "type": "service",
        "roles": ["reader"]
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: Some(identity_json),
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let ctx_id = apcore_ctx
        .identity
        .as_ref()
        .expect("identity should be set");
    assert_eq!(ctx_id.id(), "svc-1");
    assert_eq!(ctx_id.identity_type(), "service");
}

#[test]
fn test_build_context_typed_identity_takes_precedence() {
    let typed = apcore::Identity::new(
        "typed-user".to_string(),
        "human".to_string(),
        vec![],
        Default::default(),
    );
    let json_identity = json!({
        "id": "json-user",
        "type": "service",
        "roles": []
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: Some(json_identity),
        typed_identity: Some(typed),
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let ctx_id = apcore_ctx.identity.as_ref().unwrap();
    assert_eq!(
        ctx_id.id(),
        "typed-user",
        "typed_identity should take precedence"
    );
}

#[test]
fn test_build_context_writes_progress_marker_to_apcore_data() {
    let (sn, _) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let data = apcore_ctx.data.read();
    assert_eq!(data.get(MCP_PROGRESS_KEY), Some(&json!("available")));
    assert!(!data.contains_key(MCP_ELICIT_KEY));
}

#[test]
fn test_build_context_writes_elicit_marker_to_apcore_data() {
    let session = Arc::new(MockSession {
        result: ElicitResult {
            action: crate::mcp::helpers::ElicitAction::Accept,
            content: None,
        },
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: Some(session),
        identity: None,
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let data = apcore_ctx.data.read();
    assert_eq!(data.get(MCP_ELICIT_KEY), Some(&json!("available")));
    assert!(!data.contains_key(MCP_PROGRESS_KEY));
}

#[test]
fn test_build_context_no_markers_when_no_callbacks() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let data = apcore_ctx.data.read();
    assert!(data.is_empty());
}

#[test]
fn test_build_context_trace_id_consistent() {
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (ctx_value, _, apcore_ctx, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let json_trace = ctx_value["trace_id"].as_str().unwrap();
    assert_eq!(json_trace, &apcore_ctx.trace_id);
}

// ==================================================================
// redact_sensitive logging tests
// ==================================================================

#[test]
fn test_redact_inputs_no_schema() {
    let router = ExecutionRouter::stub();
    let inputs = json!({"password": "secret", "name": "Alice"});
    let redacted = router.redact_inputs("unknown_tool", &inputs);
    // Without schema, inputs are returned as-is
    assert_eq!(redacted, inputs);
}

#[test]
fn test_redact_inputs_with_sensitive_schema() {
    let schema = json!({
        "type": "object",
        "properties": {
            "password": {"type": "string", "x-sensitive": true},
            "name": {"type": "string"}
        }
    });
    let mut schemas = HashMap::new();
    schemas.insert("my_tool".to_string(), schema);

    let router = ExecutionRouter::stub().with_tool_schemas(schemas);
    let inputs = json!({"password": "secret123", "name": "Alice"});
    let redacted = router.redact_inputs("my_tool", &inputs);

    assert_eq!(redacted["name"], "Alice");
    assert_eq!(redacted["password"], apcore::REDACTED_VALUE);
}

#[test]
fn test_redact_inputs_secret_prefix_key() {
    let schema = json!({"type": "object", "properties": {}});
    let mut schemas = HashMap::new();
    schemas.insert("my_tool".to_string(), schema);

    let router = ExecutionRouter::stub().with_tool_schemas(schemas);
    let inputs = json!({"_secret_token": "abc", "name": "Bob"});
    let redacted = router.redact_inputs("my_tool", &inputs);

    assert_eq!(redacted["name"], "Bob");
    assert_eq!(redacted["_secret_token"], apcore::REDACTED_VALUE);
}

#[test]
fn test_with_tool_schemas_builder() {
    let mut schemas = HashMap::new();
    schemas.insert("tool_a".to_string(), json!({"type": "object"}));
    let router = ExecutionRouter::stub().with_tool_schemas(schemas);
    assert!(router.tool_schemas.contains_key("tool_a"));
}

#[tokio::test]
async fn test_progress_callback_sends_notification() {
    let (sn, captured) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok-1".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let cb = data
        .get(MCP_PROGRESS_KEY)
        .unwrap()
        .downcast_ref::<crate::mcp::helpers::ProgressCallback>()
        .unwrap();
    cb(0.5, Some(1.0), Some("halfway".into())).await;

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 1);
    let notif = &notifications[0];
    assert_eq!(notif["method"], "notifications/progress");
    assert_eq!(notif["params"]["progressToken"], "tok-1");
    assert_eq!(notif["params"]["message"], "halfway");
}

#[tokio::test]
async fn test_progress_callback_includes_message() {
    let (sn, captured) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::Integer(42)),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let cb = data
        .get(MCP_PROGRESS_KEY)
        .unwrap()
        .downcast_ref::<crate::mcp::helpers::ProgressCallback>()
        .unwrap();
    cb(1.0, None, Some("doing stuff".into())).await;

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications[0]["params"]["message"], "doing stuff");
}

#[tokio::test]
async fn test_progress_callback_omits_message() {
    let (sn, captured) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let cb = data
        .get(MCP_PROGRESS_KEY)
        .unwrap()
        .downcast_ref::<crate::mcp::helpers::ProgressCallback>()
        .unwrap();
    cb(1.0, None, None).await;

    let notifications = captured.lock().unwrap();
    assert!(notifications[0]["params"].get("message").is_none());
}

#[tokio::test]
async fn test_elicit_callback_returns_result() {
    use crate::mcp::helpers::ElicitAction;
    let session = Arc::new(MockSession {
        result: ElicitResult {
            action: ElicitAction::Accept,
            content: Some(json!({"name": "Alice"})),
        },
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: Some(session),
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    let cb = data
        .get(MCP_ELICIT_KEY)
        .unwrap()
        .downcast_ref::<crate::mcp::helpers::ElicitCallback>()
        .unwrap();
    let result = cb("confirm?".into(), None).await.unwrap();
    assert_eq!(result.action, ElicitAction::Accept);
    assert_eq!(result.content.unwrap()["name"], "Alice");
}

#[tokio::test]
async fn test_native_elicitation_accepts_an_omitted_content_field() {
    let session = Arc::new(MockSession {
        result: ElicitResult {
            action: crate::mcp::helpers::ElicitAction::Accept,
            content: None,
        },
    });
    let handler = native_elicitation_handler(session, CancelToken::new());
    let result = handler(apcore::ElicitationRequest {
        message: "confirm?".to_string(),
        requested_schema: None,
    })
    .await
    .unwrap();
    assert_eq!(
        result,
        apcore::ElicitationResult::Accept {
            content: Default::default()
        }
    );
}

// ==================================================================
// Task 5: Non-streaming path tests
// ==================================================================

/// A mock executor that always fails.
struct FailingExecutor {
    error: ExecutorError,
}

impl FailingExecutor {
    fn new(code: &str, message: &str) -> Self {
        Self {
            error: ExecutorError::Execution {
                code: code.to_string(),
                message: message.to_string(),
                details: None,
            },
        }
    }

    fn with_guidance(code: &str, message: &str, details: Value) -> Self {
        Self {
            error: ExecutorError::Execution {
                code: code.to_string(),
                message: message.to_string(),
                details: Some(details),
            },
        }
    }
}

#[async_trait]
impl Executor for FailingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        // Clone the error fields manually since ExecutorError doesn't impl Clone
        match &self.error {
            ExecutorError::Execution {
                code,
                message,
                details,
            } => Err(ExecutorError::Execution {
                code: code.clone(),
                message: message.clone(),
                details: details.clone(),
            }),
            _ => Err(ExecutorError::Other("unknown".into())),
        }
    }
}

#[tokio::test]
async fn test_call_async_success() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let (content, is_error, _trace_id) = router
        .handle_call_async_with_hint("test.module", &json!({"key": "value"}), None, None, None)
        .await;
    assert!(!is_error);
    assert_eq!(content.len(), 1);
    assert_eq!(content[0].content_type, "text");
    // Result should be JSON-formatted
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["module"], "test.module");
    assert_eq!(parsed["echo"]["key"], "value");
}

#[tokio::test]
async fn test_call_async_success_with_trace_id() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let ctx = json!({"trace_id": "trace-abc-123"});
    let (_content, is_error, trace_id) = router
        .handle_call_async_with_hint("test.module", &json!({}), Some(&ctx), None, None)
        .await;
    assert!(!is_error);
    assert_eq!(trace_id, Some("trace-abc-123".to_string()));
}

#[tokio::test]
async fn test_call_async_success_custom_formatter() {
    let formatter: OutputFormatter = Box::new(|val| {
        let obj = val.as_object().unwrap();
        Ok(format!("keys={}", obj.len()))
    });
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, Some(formatter));
    let (content, is_error, _) = router
        .handle_call_async_with_hint("test.module", &json!({"a": 1}), None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert_eq!(text, "keys=2"); // "module" and "echo"
}

#[tokio::test]
async fn test_call_async_error_mapped() {
    let router = ExecutionRouter::new(
        Box::new(FailingExecutor::new(
            "MODULE_EXECUTE_ERROR",
            "division by zero",
        )),
        false,
        None,
    );
    let (content, is_error, _) = router
        .handle_call_async_with_hint("test.module", &json!({}), None, None, None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("division by zero"));
}

#[tokio::test]
async fn test_call_async_error_text_includes_message() {
    let router = ExecutionRouter::new(
        Box::new(FailingExecutor::new("ERR", "something went wrong")),
        false,
        None,
    );
    let (content, is_error, _) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("something went wrong"));
}

#[tokio::test]
async fn test_call_async_error_is_error_true() {
    let router = ExecutionRouter::new(Box::new(FailingExecutor::new("ERR", "fail")), false, None);
    let (_, is_error, _) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, None)
        .await;
    assert!(is_error);
}

#[tokio::test]
async fn test_call_async_error_no_trace_id() {
    let router = ExecutionRouter::new(Box::new(FailingExecutor::new("ERR", "fail")), false, None);
    let (_, _, trace_id) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, None)
        .await;
    assert!(trace_id.is_none());
}

#[tokio::test]
async fn test_call_async_error_with_ai_guidance() {
    let details = json!({
        "retryable": true,
        "aiGuidance": "Try with smaller input",
    });
    let router = ExecutionRouter::new(
        Box::new(FailingExecutor::with_guidance("ERR", "too large", details)),
        false,
        None,
    );
    let (content, is_error, _) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("too large"));
    assert!(text.contains("retryable"));
    assert!(text.contains("Try with smaller input"));
}

#[test]
fn test_build_error_text_simple() {
    let error = ExecutorError::Execution {
        code: "ERR".into(),
        message: "Something broke".into(),
        details: None,
    };
    let text = ExecutionRouter::build_error_text(&error);
    assert_eq!(text, "Something broke");
}

#[test]
fn test_build_error_text_with_retryable() {
    let error = ExecutorError::Execution {
        code: "ERR".into(),
        message: "Temporary failure".into(),
        details: Some(json!({"retryable": true})),
    };
    let text = ExecutionRouter::build_error_text(&error);
    assert!(text.starts_with("Temporary failure"));
    assert!(text.contains(r#""retryable":true"#));
}

#[test]
fn test_build_error_text_with_all_guidance() {
    let error = ExecutorError::Execution {
        code: "ERR".into(),
        message: "Failed".into(),
        details: Some(json!({
            "retryable": true,
            "aiGuidance": "reduce input",
            "userFixable": false,
            "suggestion": "try again"
        })),
    };
    let text = ExecutionRouter::build_error_text(&error);
    assert!(text.starts_with("Failed\n\n"));
    assert!(text.contains("retryable"));
    assert!(text.contains("aiGuidance"));
    assert!(text.contains("userFixable"));
    assert!(text.contains("suggestion"));
}

// ==================================================================
// Task 6: Streaming path tests
// ==================================================================

/// Mock executor that streams specific chunks.
struct StreamingMockExecutor {
    chunks: Vec<Result<Value, ExecutorError>>,
}

#[async_trait]
impl Executor for StreamingMockExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(json!({"fallback": true}))
    }

    fn stream(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<StreamResult> {
        // We need to clone the data for the stream
        let chunks: Vec<Result<Value, ExecutorError>> = self
            .chunks
            .iter()
            .map(|r| match r {
                Ok(v) => Ok(v.clone()),
                Err(ExecutorError::Execution {
                    code,
                    message,
                    details,
                }) => Err(ExecutorError::Execution {
                    code: code.clone(),
                    message: message.clone(),
                    details: details.clone(),
                }),
                _ => Err(ExecutorError::Other("clone error".into())),
            })
            .collect();
        Some(Box::pin(tokio_stream::iter(chunks)))
    }
}

/// Mock executor that returns None for stream (no streaming support).
struct NonStreamingExecutor;

#[async_trait]
impl Executor for NonStreamingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(json!({"non_streaming": true}))
    }
    // stream() defaults to None
}

#[tokio::test]
async fn test_stream_single_chunk() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({"result": 42}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok-1".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["result"], 42);

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 1);
}

#[tokio::test]
async fn test_stream_multiple_chunks_merged() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![
            Ok(json!({"a": 1})),
            Ok(json!({"b": 2})),
            Ok(json!({"c": 3})),
        ],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["a"], 1);
    assert_eq!(parsed["b"], 2);
    assert_eq!(parsed["c"], 3);

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 3);
}

#[tokio::test]
async fn test_stream_empty() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor { chunks: vec![] };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed, json!({}));

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 0);
}

#[tokio::test]
async fn test_stream_progress_notification_structure() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({"key": "val"}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("my-token".into());
    router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;

    let notifications = captured.lock().unwrap();
    let notif = &notifications[0];
    assert_eq!(notif["method"], "notifications/progress");
    assert_eq!(notif["params"]["progressToken"], "my-token");
    assert_eq!(notif["params"]["progress"], 1); // 1-indexed
    assert!(notif["params"]["total"].is_null());
    // message is the JSON serialized chunk
    let msg = notif["params"]["message"].as_str().unwrap();
    let chunk: Value = serde_json::from_str(msg).unwrap();
    assert_eq!(chunk["key"], "val");
}

#[tokio::test]
async fn test_stream_progress_token_string() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("str-tok".into());
    router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications[0]["params"]["progressToken"], "str-tok");
}

#[tokio::test]
async fn test_stream_progress_token_integer() {
    let (sn, captured) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::Integer(99);
    router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications[0]["params"]["progressToken"], 99);
}

#[tokio::test]
async fn test_stream_accumulates_nested() {
    let (sn, _) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({"data": {"x": 1}})), Ok(json!({"data": {"y": 2}}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["data"]["x"], 1);
    assert_eq!(parsed["data"]["y"], 2);
}

#[tokio::test]
async fn test_stream_error_mid_stream() {
    let (sn, _) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![
            Ok(json!({"a": 1})),
            Err(ExecutorError::Execution {
                code: "ERR".into(),
                message: "stream broke".into(),
                details: None,
            }),
            Ok(json!({"c": 3})),
        ],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("stream broke"));
}

#[tokio::test]
async fn test_stream_error_is_error_true() {
    let (sn, _) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Err(ExecutorError::Execution {
            code: "ERR".into(),
            message: "fail".into(),
            details: None,
        })],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let (_, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(is_error);
}

#[tokio::test]
async fn test_stream_result_formatted() {
    let (sn, _) = make_send_notification();
    let formatter: OutputFormatter = Box::new(|val| {
        let obj = val.as_object().unwrap();
        Ok(format!("formatted:{}", obj.len()))
    });
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({"a": 1})), Ok(json!({"b": 2}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, Some(formatter));
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert_eq!(text, "formatted:2");
}

#[tokio::test]
async fn test_stream_result_has_trace_id() {
    let (sn, _) = make_send_notification();
    let executor = StreamingMockExecutor {
        chunks: vec![Ok(json!({"a": 1}))],
    };
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let token = ProgressToken::String("tok".into());
    let ctx = json!({"trace_id": "trace-xyz"});
    let (_, is_error, trace_id) = router
        .handle_stream("mod", &json!({}), &token, &sn, Some(&ctx), None, None)
        .await;
    assert!(!is_error);
    assert_eq!(trace_id, Some("trace-xyz".to_string()));
}

#[tokio::test]
async fn test_stream_fallback_to_non_streaming() {
    let (sn, captured) = make_send_notification();
    let router = ExecutionRouter::new(Box::new(NonStreamingExecutor), false, None);
    let token = ProgressToken::String("tok".into());
    let (content, is_error, _) = router
        .handle_stream("mod", &json!({}), &token, &sn, None, None, None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["non_streaming"], true);

    // No progress notifications should be sent (fell back)
    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 0);
}

// ==================================================================
// Task 7: Input validation tests
// ==================================================================

#[test]
fn test_format_validation_errors_single_field() {
    let errors = vec![ValidationError {
        field: Some("name".to_string()),
        message: "is required".to_string(),
        errors: vec![],
    }];
    let result = ExecutionRouter::format_validation_errors(&errors);
    assert_eq!(result, "name: is required");
}

#[test]
fn test_format_validation_errors_multiple_fields() {
    let errors = vec![
        ValidationError {
            field: Some("name".to_string()),
            message: "is required".to_string(),
            errors: vec![],
        },
        ValidationError {
            field: Some("age".to_string()),
            message: "must be positive".to_string(),
            errors: vec![],
        },
    ];
    let result = ExecutionRouter::format_validation_errors(&errors);
    assert_eq!(result, "name: is required; age: must be positive");
}

#[test]
fn test_format_validation_errors_nested() {
    let errors = vec![ValidationError {
        field: Some("address".to_string()),
        message: "has errors".to_string(),
        errors: vec![
            ValidationError {
                field: Some("street".to_string()),
                message: "is required".to_string(),
                errors: vec![],
            },
            ValidationError {
                field: Some("zip".to_string()),
                message: "is invalid".to_string(),
                errors: vec![],
            },
        ],
    }];
    let result = ExecutionRouter::format_validation_errors(&errors);
    assert_eq!(result, "street: is required; zip: is invalid");
}

#[test]
fn test_format_validation_errors_no_field() {
    let errors = vec![ValidationError {
        field: None,
        message: "general error".to_string(),
        errors: vec![],
    }];
    let result = ExecutionRouter::format_validation_errors(&errors);
    assert_eq!(result, "general error");
}

#[test]
fn test_format_validation_errors_nested_no_field() {
    let errors = vec![ValidationError {
        field: None,
        message: "parent".to_string(),
        errors: vec![ValidationError {
            field: None,
            message: "child error".to_string(),
            errors: vec![],
        }],
    }];
    let result = ExecutionRouter::format_validation_errors(&errors);
    assert_eq!(result, "?: child error");
}

#[tokio::test]
async fn test_validation_disabled_skips() {
    // With validate_inputs=false, executor.validate() is never relevant
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), false, None);
    // FullMockExecutor would return invalid for {"invalid": true}
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"invalid": true}), None)
        .await;
    // Should NOT return validation error — validation disabled
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(!text.contains("Validation failed"));
}

#[tokio::test]
async fn test_validation_enabled_valid_inputs() {
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"name": "ok"}), None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(!text.contains("Validation failed"));
}

#[tokio::test]
async fn test_validation_enabled_invalid_inputs() {
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"invalid": true}), None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("Validation failed"));
    assert!(text.contains("invalid: field is not allowed"));
}

#[tokio::test]
async fn test_validation_returns_is_error_true() {
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (_, is_error, trace_id) = router
        .handle_call_with_extra("mod", &json!({"invalid": true}), None)
        .await;
    assert!(is_error);
    assert!(trace_id.is_none());
}

#[tokio::test]
async fn test_validation_executor_lacks_validate() {
    // MockExecutor returns None from validate() — validation should be skipped
    let router = ExecutionRouter::new(Box::new(MockExecutor), true, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("test.module", &json!({"anything": true}), None)
        .await;
    // Should proceed to execution since validate returns None
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(!text.contains("Validation failed"));
}

// ==================================================================
// Task 8: handle_call orchestrator tests
// ==================================================================

#[test]
fn test_new_default_formatter() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    assert!(router.output_formatter.is_none());
    assert!(!router.validate_inputs);
    assert!(router.executor.is_some());
}

#[test]
fn test_new_custom_formatter() {
    let formatter: OutputFormatter = Box::new(|_| Ok("custom".into()));
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, Some(formatter));
    assert!(router.output_formatter.is_some());
}

#[test]
fn test_new_validate_inputs_flag() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), true, None);
    assert!(router.validate_inputs);
}

#[tokio::test]
async fn test_handle_call_non_streaming() {
    // Without progress_token, routes to non-streaming path
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("test.module", &json!({"key": "val"}), None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["module"], "test.module");
}

#[tokio::test]
async fn test_handle_call_streaming() {
    // With progress_token + send_notification + executor.stream(), routes to streaming
    let (sn, captured) = make_send_notification();
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    // FullMockExecutor streams {"a":1}, {"b":2}
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["a"], 1);
    assert_eq!(parsed["b"], 2);

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 2);
}

#[tokio::test]
async fn test_handle_call_streaming_missing_send_notification() {
    // With progress_token but no send_notification, falls back to non-streaming
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"x": 1}), Some(extra))
        .await;
    assert!(!is_error);
    // Should fall back to call_async which returns inputs as-is for FullMockExecutor
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["x"], 1);
}

#[tokio::test]
async fn test_handle_call_streaming_executor_no_stream() {
    // Executor doesn't support streaming, falls back to non-streaming
    let (sn, captured) = make_send_notification();
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("test.module", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    // MockExecutor has no stream(), should fall back
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["module"], "test.module");

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 0);
}

#[tokio::test]
async fn test_handle_call_validation_before_execution() {
    // With validate_inputs=true, validation runs before execution
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (_, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"name": "ok"}), None)
        .await;
    assert!(!is_error);
}

#[tokio::test]
async fn test_handle_call_validation_failure_short_circuits() {
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({"invalid": true}), None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("Validation failed"));
}

#[tokio::test]
async fn test_handle_call_passes_identity() {
    // Identity from CallExtra is passed to context
    let identity = json!({"id": "user-1"});
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: Some(identity),
        typed_identity: None,
    };
    // Use IdentityCapturingExecutor to verify
    let router = ExecutionRouter::new(Box::new(IdentityCapturingExecutor), false, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["identity"]["id"], "user-1");
}

#[tokio::test]
async fn test_handle_call_no_extra() {
    // None extra works correctly (non-streaming, no callbacks)
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let (content, is_error, _) = router
        .handle_call_with_extra("test.module", &json!({"k": "v"}), None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("test.module"));
}

/// Executor that captures the context identity.
struct IdentityCapturingExecutor;

#[async_trait]
impl Executor for IdentityCapturingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        // Return the context so test can inspect it
        Ok(context.cloned().unwrap_or(Value::Null))
    }
}

// ==================================================================
// Task 8: handle_call (Value-based) orchestrator tests
// ==================================================================

#[tokio::test]
async fn test_handle_call_value_non_streaming() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let (content, is_error, _) = router
        .handle_call("test.module", &json!({"key": "val"}), None)
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["module"], "test.module");
}

#[tokio::test]
async fn test_handle_call_value_with_identity() {
    let router = ExecutionRouter::new(Box::new(IdentityCapturingExecutor), false, None);
    let extra = json!({"identity": {"id": "user-2"}});
    let (content, is_error, _) = router.handle_call("mod", &json!({}), Some(&extra)).await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["identity"]["id"], "user-2");
}

#[tokio::test]
async fn test_handle_call_value_validation_failure() {
    let router = ExecutionRouter::new(Box::new(FullMockExecutor), true, None);
    let (content, is_error, _) = router
        .handle_call("mod", &json!({"invalid": true}), None)
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("Validation failed"));
}

// ==================================================================
// Task 9: Integration tests (end-to-end)
// ==================================================================

/// Configurable mock executor for integration tests.
struct ConfigurableExecutor {
    call_result: std::sync::Mutex<Option<Result<Value, ExecutorError>>>,
    stream_chunks: std::sync::Mutex<Option<Vec<Result<Value, ExecutorError>>>>,
    validate_result: std::sync::Mutex<Option<ValidationResult>>,
    calls: std::sync::Mutex<Vec<(String, Value)>>,
}

impl ConfigurableExecutor {
    fn new() -> Self {
        Self {
            call_result: std::sync::Mutex::new(None),
            stream_chunks: std::sync::Mutex::new(None),
            validate_result: std::sync::Mutex::new(None),
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn with_call_result(self, result: Result<Value, ExecutorError>) -> Self {
        *self.call_result.lock().unwrap() = Some(result);
        self
    }

    fn with_stream_chunks(self, chunks: Vec<Result<Value, ExecutorError>>) -> Self {
        *self.stream_chunks.lock().unwrap() = Some(chunks);
        self
    }

    fn with_validate_result(self, result: ValidationResult) -> Self {
        *self.validate_result.lock().unwrap() = Some(result);
        self
    }

    #[allow(dead_code)]
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl Executor for ConfigurableExecutor {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        self.calls
            .lock()
            .unwrap()
            .push((module_id.to_string(), inputs.clone()));
        match self.call_result.lock().unwrap().take() {
            Some(result) => match result {
                Ok(v) => Ok(v),
                Err(ExecutorError::Execution {
                    code,
                    message,
                    details,
                }) => Err(ExecutorError::Execution {
                    code,
                    message,
                    details,
                }),
                Err(ExecutorError::Validation(msg)) => Err(ExecutorError::Validation(msg)),
                Err(e) => Err(e),
            },
            None => Ok(inputs.clone()),
        }
    }

    fn stream(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<StreamResult> {
        let chunks = self.stream_chunks.lock().unwrap().take()?;
        let cloned: Vec<Result<Value, ExecutorError>> = chunks
            .into_iter()
            .map(|r| match r {
                Ok(v) => Ok(v),
                Err(ExecutorError::Execution {
                    code,
                    message,
                    details,
                }) => Err(ExecutorError::Execution {
                    code,
                    message,
                    details,
                }),
                Err(ExecutorError::Validation(msg)) => Err(ExecutorError::Validation(msg)),
                Err(e) => Err(e),
            })
            .collect();
        Some(Box::pin(tokio_stream::iter(cloned)))
    }

    fn validate(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
    ) -> Option<ValidationResult> {
        self.validate_result.lock().unwrap().take()
    }
}

#[tokio::test]
async fn test_e2e_simple_call() {
    let executor =
        ConfigurableExecutor::new().with_call_result(Ok(json!({"status": "ok", "count": 42})));
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let (content, is_error, trace_id) = router
        .handle_call_with_extra("my.tool", &json!({"input": 1}), None)
        .await;
    assert!(!is_error);
    assert!(trace_id.is_some()); // context always gets a trace_id
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["count"], 42);
}

#[tokio::test]
async fn test_e2e_call_with_custom_formatter() {
    let executor = ConfigurableExecutor::new().with_call_result(Ok(json!({"x": 1, "y": 2})));
    let formatter: OutputFormatter = Box::new(|val| {
        let keys: Vec<&str> = val
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        Ok(format!("Keys: {}", keys.join(", ")))
    });
    let router = ExecutionRouter::new(Box::new(executor), false, Some(formatter));
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.starts_with("Keys: "));
}

#[tokio::test]
async fn test_e2e_call_error_mapped() {
    let executor = ConfigurableExecutor::new().with_call_result(Err(ExecutorError::Execution {
        code: "ERR_DIVIDE".into(),
        message: "cannot divide by zero".into(),
        details: None,
    }));
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("cannot divide by zero"));
}

#[tokio::test]
async fn test_e2e_call_with_identity() {
    let _executor = ConfigurableExecutor::new();
    let router = ExecutionRouter::new(Box::new(IdentityCapturingExecutor), false, None);
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: Some(json!({"user": "alice", "role": "admin"})),
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["identity"]["user"], "alice");
    assert_eq!(parsed["identity"]["role"], "admin");
}

#[tokio::test]
async fn test_e2e_streaming_three_chunks() {
    let (sn, captured) = make_send_notification();
    let executor = ConfigurableExecutor::new().with_stream_chunks(vec![
        Ok(json!({"part": "a"})),
        Ok(json!({"data": 1})),
        Ok(json!({"part": "c", "data": 2})),
    ]);
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok-e2e".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["part"], "c"); // last "part" wins
    assert_eq!(parsed["data"], 2); // last "data" wins

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 3);
}

#[tokio::test]
async fn test_e2e_streaming_notification_content() {
    let (sn, captured) = make_send_notification();
    let executor =
        ConfigurableExecutor::new().with_stream_chunks(vec![Ok(json!({"step": "done"}))]);
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok-notif".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 1);
    let notif = &notifications[0];
    assert_eq!(notif["method"], "notifications/progress");
    assert_eq!(notif["params"]["progressToken"], "tok-notif");
    assert_eq!(notif["params"]["progress"], 1);
    let msg = notif["params"]["message"].as_str().unwrap();
    let chunk: Value = serde_json::from_str(msg).unwrap();
    assert_eq!(chunk["step"], "done");
}

#[tokio::test]
async fn test_e2e_streaming_error_mid_stream() {
    let (sn, _) = make_send_notification();
    let executor = ConfigurableExecutor::new().with_stream_chunks(vec![
        Ok(json!({"a": 1})),
        Err(ExecutorError::Execution {
            code: "STREAM_ERR".into(),
            message: "stream failed at chunk 2".into(),
            details: None,
        }),
    ]);
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("stream failed at chunk 2"));
}

#[tokio::test]
async fn test_e2e_legacy_stream_panics_return_tool_error_without_reexecution() {
    use futures::StreamExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct LegacyStream(Arc<AtomicUsize>);

    #[async_trait]
    impl Executor for LegacyStream {
        async fn call_async(
            &self,
            _module_id: &str,
            _inputs: &Value,
            _context: Option<&Value>,
            _version_hint: Option<&str>,
        ) -> Result<Value, ExecutorError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"unexpected_fallback": true}))
        }

        fn stream(
            &self,
            _module_id: &str,
            inputs: &Value,
            _context: Option<&Value>,
            _version_hint: Option<&str>,
        ) -> Option<StreamResult> {
            let first = futures::stream::iter([Ok(json!({"first": true}))]);
            match inputs["panic"].as_str() {
                Some("poll") => Some(Box::pin(first.chain(futures::stream::poll_fn(|_| {
                    panic!("legacy producer panic")
                })))),
                Some("open") => panic!("legacy stream opening panic"),
                _ => Some(Box::pin(first)),
            }
        }
    }

    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let router = ExecutionRouter::new(
        Box::new(LegacyStream(Arc::clone(&fallback_calls))),
        false,
        None,
    );
    let (send, notifications) = make_send_notification();
    let extra = || CallExtra {
        progress_token: Some(ProgressToken::Integer(1)),
        send_notification: Some(Arc::clone(&send)),
        session: None,
        identity: None,
        typed_identity: None,
    };
    for phase in ["poll", "open"] {
        let (content, is_error, _) = router
            .handle_call_with_extra("mod", &json!({"panic": phase}), Some(extra()))
            .await;
        assert!(is_error, "{phase}");
        assert!(content[0]
            .data
            .as_str()
            .unwrap()
            .contains("executor panicked"));
    }
    assert_eq!(notifications.lock().unwrap().len(), 1);

    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra()))
        .await;
    assert!(!is_error);
    assert_eq!(
        serde_json::from_str::<Value>(content[0].data.as_str().unwrap()).unwrap(),
        json!({"first": true})
    );
    assert_eq!(notifications.lock().unwrap().len(), 2);
    assert_eq!(fallback_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_e2e_streaming_fallback_no_support() {
    // Executor without stream support falls back to non-streaming
    let (sn, captured) = make_send_notification();
    let executor = ConfigurableExecutor::new().with_call_result(Ok(json!({"fallback": true})));
    // Don't set stream_chunks — stream() returns None
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (content, is_error, _) = router
        .handle_call_with_extra("mod", &json!({}), Some(extra))
        .await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["fallback"], true);

    let notifications = captured.lock().unwrap();
    assert_eq!(notifications.len(), 0);
}

#[tokio::test]
async fn test_e2e_validation_pass() {
    let executor = ConfigurableExecutor::new()
        .with_validate_result(ValidationResult {
            valid: true,
            errors: vec![],
            requires_approval: false,
        })
        .with_call_result(Ok(json!({"result": "success"})));
    let router = ExecutionRouter::new(Box::new(executor), true, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["result"], "success");
}

#[tokio::test]
async fn test_e2e_validation_fail() {
    let executor = ConfigurableExecutor::new()
        .with_validate_result(ValidationResult {
            valid: false,
            errors: vec![ValidationError {
                field: Some("email".to_string()),
                message: "is not a valid email".to_string(),
                errors: vec![],
            }],
            requires_approval: false,
        })
        .with_call_result(Ok(json!({"should": "not reach"})));
    let router = ExecutionRouter::new(Box::new(executor), true, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("Validation failed"));
    assert!(text.contains("email: is not a valid email"));
}

#[tokio::test]
async fn test_e2e_validation_disabled() {
    // Even with invalid validation result, execution proceeds when disabled
    let executor = ConfigurableExecutor::new()
        .with_validate_result(ValidationResult {
            valid: false,
            errors: vec![ValidationError {
                field: Some("x".to_string()),
                message: "bad".to_string(),
                errors: vec![],
            }],
            requires_approval: false,
        })
        .with_call_result(Ok(json!({"executed": true})));
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["executed"], true);
}

#[tokio::test]
async fn test_e2e_no_extra() {
    let executor = ConfigurableExecutor::new().with_call_result(Ok(json!({"ok": true})));
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(!is_error);
    let text = content[0].data.as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["ok"], true);
}

#[tokio::test]
async fn test_e2e_error_with_ai_guidance() {
    let executor = ConfigurableExecutor::new().with_call_result(Err(ExecutorError::Execution {
        code: "RATE_LIMIT".into(),
        message: "Too many requests".into(),
        details: Some(json!({
            "retryable": true,
            "aiGuidance": "Wait 10 seconds and retry",
            "suggestion": "reduce request rate"
        })),
    }));
    let router = ExecutionRouter::new(Box::new(executor), false, None);
    let (content, is_error, _) = router.handle_call_with_extra("mod", &json!({}), None).await;
    assert!(is_error);
    let text = content[0].data.as_str().unwrap();
    assert!(text.contains("Too many requests"));
    assert!(text.contains("retryable"));
    assert!(text.contains("Wait 10 seconds and retry"));
    assert!(text.contains("suggestion"));
}

#[tokio::test]
async fn test_e2e_progress_callback_in_context() {
    // Verify that progress callback is accessible via context data
    let (sn, _) = make_send_notification();
    let extra = CallExtra {
        progress_token: Some(ProgressToken::String("tok".into())),
        send_notification: Some(sn),
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(data.contains_key(MCP_PROGRESS_KEY));
}

#[tokio::test]
async fn test_e2e_elicit_callback_in_context() {
    let session = Arc::new(MockSession {
        result: ElicitResult {
            action: crate::mcp::helpers::ElicitAction::Accept,
            content: None,
        },
    });
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: Some(session),
        identity: None,
        typed_identity: None,
    };
    let (_, data, _, _elicit_guard) = ExecutionRouter::build_context(&extra);
    assert!(data.contains_key(MCP_ELICIT_KEY));
}

// ==================================================================
// Task 3: trace capture via call_with_trace
// Task 4: version_hint passthrough
// ==================================================================

struct TracingExecutor;

#[async_trait]
impl Executor for TracingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(inputs.clone())
    }

    async fn call_with_trace(
        &self,
        module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<Result<(Value, Value), ExecutorError>> {
        let trace = json!({
            "module_id": module_id,
            "strategy_name": "standard",
            "total_duration_ms": 1.5,
            "steps": [
                {"name": "acl", "duration_ms": 0.1, "skipped": false},
                {"name": "execute", "duration_ms": 1.0, "skipped": false},
            ],
        });
        Some(Ok((json!({"ok": true}), trace)))
    }
}

#[tokio::test]
async fn test_trace_enabled_emits_trace_content_item() {
    let router = ExecutionRouter::new(Box::new(TracingExecutor), false, None).with_trace(true);
    let (content, is_error, _) = router.handle_call("mod", &json!({}), None).await;
    assert!(!is_error);
    let trace_item = content
        .iter()
        .find(|c| c.content_type == "trace")
        .expect("trace content item expected");
    let steps = trace_item
        .data
        .get("steps")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(steps.len(), 2);
}

struct VersionHintCapturingExecutor {
    captured: Arc<std::sync::Mutex<Option<String>>>,
}

#[async_trait]
impl Executor for VersionHintCapturingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        *self.captured.lock().unwrap() = version_hint.map(|s| s.to_string());
        Ok(json!({"ok": true}))
    }
}

#[tokio::test]
async fn test_version_hint_flows_through() {
    // SDK callers can pass wrapped metadata as source #2 of the cascade.
    let captured: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let exec = VersionHintCapturingExecutor {
        captured: Arc::clone(&captured),
    };
    let router = ExecutionRouter::new(Box::new(exec), false, None);
    let extras = json!({ "_meta": { "apcore": { "version": "2.0.1" } } });
    let (_content, is_error, _) = router.handle_call("mod", &json!({}), Some(&extras)).await;
    assert!(!is_error);
    assert_eq!(captured.lock().unwrap().clone(), Some("2.0.1".to_string()));
}

#[tokio::test]
async fn test_version_hint_ignores_top_level_apcore() {
    // Top-level apcore is a wire metadata field, normalized by ServerHandler.
    let captured: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let exec = VersionHintCapturingExecutor {
        captured: Arc::clone(&captured),
    };
    let router = ExecutionRouter::new(Box::new(exec), false, None);
    let extras = json!({ "apcore": { "version": "9.9.9" } });
    let (_content, is_error, _) = router.handle_call("mod", &json!({}), Some(&extras)).await;
    assert!(!is_error);
    assert_eq!(captured.lock().unwrap().clone(), None);
}

#[tokio::test]
async fn tools_call_forwards_the_documented_wire_version_hint() {
    use crate::mcp::server::factory::MCPServerFactory;
    use crate::mcp::server::server::ServerHandler;
    use crate::mcp::server::transport::McpHandler;

    let captured = Arc::new(std::sync::Mutex::new(None));
    let router = Arc::new(ExecutionRouter::new(
        Box::new(VersionHintCapturingExecutor {
            captured: Arc::clone(&captured),
        }),
        false,
        None,
    ));
    let factory = MCPServerFactory::new();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    factory.register_handlers(&mut server, vec![], router);
    let options = factory.build_init_options(&server, "test", "1.0.0", None);
    let handler = ServerHandler::from_server(&server, options).unwrap();

    for (metadata, expected) in [
        (json!({"apcore": {"version": "^2.0"}}), Some("^2.0")),
        (
            json!({
                "apcore": {"version": "2.1.0"},
                "version_hint": "1.0.0",
                "versionHint": "1.1.0",
                "_meta": {"apcore": {"version": "1.2.0"}},
            }),
            Some("2.1.0"),
        ),
        (
            json!({
                "version_hint": "1.0.0",
                "versionHint": "1.1.0",
                "_meta": {"apcore": {"version": "1.2.0"}},
            }),
            None,
        ),
        (json!({"apcore": {"version": 2}}), None),
        (json!({"apcore": {"version": "1".repeat(65)}}), None),
        (json!({"apcore": {"version": "2.0/3.0"}}), None),
    ] {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "demo.echo", "arguments": {}, "_meta": metadata},
            }))
            .await
            .unwrap();
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(captured.lock().unwrap().as_deref(), expected);
    }

    let result = server
        .call_tool(
            "demo.echo".into(),
            json!({}),
            Some(json!({
                "versionHint": "3.0.0",
                "_meta": {"apcore": {"version": "2.0.0"}},
            })),
        )
        .unwrap()
        .await;
    assert!(!result.is_error);
    assert_eq!(captured.lock().unwrap().as_deref(), Some("3.0.0"));
}

// ==================================================================
// P0 #1: W3C traceparent ↔ MCP _meta.traceparent
// ==================================================================

#[test]
fn extract_traceparent_parses_valid_header() {
    // [A-D-003 regression] Real MCP traffic nests traceparent under
    // extras._meta.traceparent — extract_traceparent must honor that hop.
    let extras = json!({
        "_meta": {
            "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        }
    });
    let tp = ExecutionRouter::extract_traceparent(Some(&extras)).expect("must parse");
    assert_eq!(tp.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(tp.parent_id, "00f067aa0ba902b7");
}

#[test]
fn extract_traceparent_none_when_missing() {
    let extras = json!({});
    assert!(ExecutionRouter::extract_traceparent(Some(&extras)).is_none());
}

#[test]
fn extract_traceparent_none_when_top_level_only() {
    // [A-D-003 regression] Pre-fix Rust read traceparent at the top level
    // of extras — confirm the legacy shape is now correctly rejected.
    let extras = json!({
        "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    });
    assert!(ExecutionRouter::extract_traceparent(Some(&extras)).is_none());
}

#[test]
fn extract_traceparent_none_when_malformed() {
    let extras = json!({ "_meta": { "traceparent": "not-a-valid-header" } });
    assert!(ExecutionRouter::extract_traceparent(Some(&extras)).is_none());
}

#[test]
fn extract_traceparent_none_when_all_zero_trace_id() {
    let extras = json!({
        "_meta": {
            "traceparent": "00-00000000000000000000000000000000-00f067aa0ba902b7-01"
        }
    });
    assert!(ExecutionRouter::extract_traceparent(Some(&extras)).is_none());
}

#[tokio::test]
async fn build_context_with_trace_inherits_trace_id() {
    let extras = json!({
        "_meta": {
            "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        }
    });
    let tp = ExecutionRouter::extract_traceparent(Some(&extras));
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let (_, _, apcore_ctx, _elicit_guard) =
        ExecutionRouter::build_context_with_trace(&extra, tp, None);
    assert_eq!(apcore_ctx.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
}

#[tokio::test]
async fn build_context_with_trace_threads_cancel_token() {
    // [B-002] The cancel token registered for a call must reach the
    // Context so the executor pipeline and modules observe inbound MCP
    // `notifications/cancelled` (parity with apcore-mcp-python/-typescript).
    let extra = CallExtra {
        progress_token: None,
        send_notification: None,
        session: None,
        identity: None,
        typed_identity: None,
    };
    let token = CancelToken::new();
    let (_, _, apcore_ctx, _elicit_guard) =
        ExecutionRouter::build_context_with_trace(&extra, None, Some(token.clone()));
    let ctx_token = apcore_ctx
        .cancel_token
        .as_ref()
        .expect("cancel_token threaded into Context");
    assert!(!ctx_token.is_cancelled());
    // Cancelling via a sibling clone (as `cancel_call` does on the map's
    // token) flips the Context's token — shared `Arc<AtomicBool>` state.
    token.cancel();
    assert!(apcore_ctx.cancel_token.as_ref().unwrap().is_cancelled());
}

#[tokio::test]
async fn handle_call_inherits_traceparent_trace_id() {
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None);
    let extras = json!({
        "_meta": {
            "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        }
    });
    let (_content, is_error, trace_id) = router.handle_call("mod", &json!({}), Some(&extras)).await;
    assert!(!is_error);
    assert_eq!(
        trace_id,
        Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string())
    );
}

// ==================================================================
// P0 #2: AsyncTaskBridge routing from the router
// ==================================================================

fn make_apcore_executor() -> Arc<apcore::executor::Executor> {
    let registry = Arc::new(apcore::registry::registry::Registry::default());
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
    Arc::new(apcore::executor::Executor::in_memory_governed(
        registry, governance,
    ))
}

/// Build an executor with a single async-hinted module pre-registered.
/// Used by router tests that exercise the bridge's submit path post
/// [A-D-008] (which now rejects non-async module ids).
fn make_apcore_executor_with_async(module_id: &str) -> Arc<apcore::executor::Executor> {
    #[derive(Debug)]
    struct AsyncDummyModule;

    #[async_trait::async_trait]
    impl apcore::module::Module for AsyncDummyModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {}})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "async dummy"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &apcore::context::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    let registry = Arc::new(apcore::registry::registry::Registry::default());

    let mut metadata = std::collections::HashMap::new();
    metadata.insert("async".to_string(), json!(true));
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: "async dummy".to_string(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata,
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };

    registry
        .register(module_id, Box::new(AsyncDummyModule), descriptor)
        .expect("register async module");

    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
    Arc::new(apcore::executor::Executor::in_memory_governed(
        registry, governance,
    ))
}

/// Build an executor whose single async-hinted module echoes the context
/// identity, so a test can see what the bridge handed the task.
fn make_apcore_executor_echoing_identity(module_id: &str) -> Arc<apcore::executor::Executor> {
    #[derive(Debug)]
    struct IdentityEchoModule;

    #[async_trait::async_trait]
    impl apcore::module::Module for IdentityEchoModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {}})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "identity echo"
        }
        async fn execute(
            &self,
            _inputs: Value,
            ctx: &apcore::context::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({
                "identity_id": ctx.identity.as_ref().map(|i| i.id().to_string()),
            }))
        }
    }

    let registry = Arc::new(apcore::registry::registry::Registry::default());

    let mut metadata = std::collections::HashMap::new();
    metadata.insert("async".to_string(), json!(true));
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: "identity echo".to_string(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata,
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register(module_id, Box::new(IdentityEchoModule), descriptor)
        .expect("register async module");
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
    Arc::new(apcore::executor::Executor::in_memory_governed(
        registry, governance,
    ))
}

/// [A-D-FA-7] The async-bridge branch of `handle_call` resolved identity
/// from `extra` alone, unlike `build_context_with_trace` which also falls
/// back to the `AUTH_IDENTITY` task-local. A transport path that binds the
/// task-local but passes no `extra` therefore submitted the task anonymous,
/// where Python and TypeScript read their ContextVar / AsyncLocalStorage
/// inside the handler and keep the identity.
#[tokio::test]
async fn async_bridge_submit_uses_the_ambient_identity() {
    use crate::task_management::TaskStatus;

    let bridge = Arc::new(AsyncTaskBridge::new(make_apcore_executor_echoing_identity(
        "echo.module",
    )));
    let router = ExecutionRouter::new(Box::new(MockExecutor), false, None)
        .with_async_bridge(Arc::clone(&bridge));

    let identity = apcore::Identity::new(
        "ambient-user".to_string(),
        "user".to_string(),
        vec![],
        Default::default(),
    );

    let (content, is_error, _) = AUTH_IDENTITY
        .scope(Some(identity), async {
            router
                .handle_call(
                    "__apcore_task_submit",
                    &json!({"module_id": "echo.module", "arguments": {}}),
                    None,
                )
                .await
        })
        .await;
    assert!(!is_error, "submit must succeed: {content:?}");

    let envelope: Value =
        serde_json::from_str(content[0].data.as_str().expect("string content")).unwrap();
    let task_id = envelope["task_id"].as_str().expect("task_id").to_string();

    // Poll until the task finishes; the module returns immediately.
    let mut info = None;
    for _ in 0..200 {
        match bridge.get_status(&task_id) {
            Ok(Some(i)) if i.status == TaskStatus::Completed || i.status == TaskStatus::Failed => {
                info = Some(i);
                break;
            }
            _ => tokio::task::yield_now().await,
        }
    }
    let info = info.expect("task must reach a terminal state");
    assert_eq!(info.status, TaskStatus::Completed, "task failed: {info:?}");
    assert_eq!(
        info.result.as_ref().and_then(|r| r["identity_id"].as_str()),
        Some("ambient-user"),
        "the submitted task must carry the ambient identity; got: {:?}",
        info.result
    );
}

#[tokio::test]
async fn meta_tool_submit_routes_via_async_bridge() {
    // Use an executor with `some.module` pre-registered as async-hinted
    // so the bridge's [A-D-008] guard (ASYNC_MODULE_NOT_ASYNC) does not
    // reject the submit. The bridge requires the target module to be
    // registered AND async-hinted to accept __apcore_task_submit.
    let bridge = Arc::new(AsyncTaskBridge::new(make_apcore_executor_with_async(
        "some.module",
    )));
    let router =
        ExecutionRouter::new(Box::new(MockExecutor), false, None).with_async_bridge(bridge);
    let (content, is_error, trace_id) = router
        .handle_call(
            "__apcore_task_submit",
            &json!({"module_id": "some.module", "arguments": {}}),
            None,
        )
        .await;
    assert!(!is_error);
    assert!(trace_id.is_some());
    // Content must be the spec envelope: {task_id, status: "pending"}.
    // [A-D-007] regression — pre-fix Rust serialised the full TaskInfo
    // which would have included module_id; the spec envelope omits it.
    let text = match &content[0].data {
        Value::String(s) => s.clone(),
        _ => panic!("expected string content"),
    };
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert!(parsed.get("task_id").is_some(), "task_id required");
    assert_eq!(
        parsed.get("status").and_then(|v| v.as_str()),
        Some("pending"),
        "status must be 'pending' per spec; got: {parsed:?}"
    );
    assert!(
        parsed.get("module_id").is_none(),
        "envelope must NOT contain module_id (spec shape); got: {parsed:?}"
    );
}

#[tokio::test]
async fn approval_check_meta_tool_routes_via_approval_bridge() {
    // [H-1] When an ApprovalBridge is installed, the router must
    // short-circuit `__apcore_approval_check` to the bridge instead of
    // dispatching to the executor.
    use crate::mcp::server::approval_bridge::ApprovalBridge;
    use apcore::approval::{ApprovalHandler, ApprovalRequest, ApprovalResult};
    use apcore::errors::ModuleError;

    #[derive(Debug)]
    struct StubHandler;
    #[async_trait]
    impl ApprovalHandler for StubHandler {
        async fn request_approval(
            &self,
            _request: &ApprovalRequest,
        ) -> Result<ApprovalResult, ModuleError> {
            let mut r = ApprovalResult::default();
            r.status = "approved".to_string();
            Ok(r)
        }
        async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
            let mut r = ApprovalResult::default();
            r.status = "approved".to_string();
            Ok(r)
        }
    }

    let bridge = Arc::new(ApprovalBridge::new(Arc::new(StubHandler)));
    let router =
        ExecutionRouter::new(Box::new(MockExecutor), false, None).with_approval_bridge(bridge);
    let (content, is_error, _trace_id) = router
        .handle_call(
            "__apcore_approval_check",
            &json!({"approval_id": "abc-123"}),
            None,
        )
        .await;
    assert!(!is_error);
    let text = match &content[0].data {
        Value::String(s) => s.clone(),
        _ => panic!("expected string content"),
    };
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        parsed.get("status").and_then(|v| v.as_str()),
        Some("approved")
    );
    assert_eq!(
        parsed.get("approval_id").and_then(|v| v.as_str()),
        Some("abc-123")
    );
}

#[tokio::test]
async fn async_hinted_module_routes_via_bridge() {
    // [A-D-031] Static `async_module_ids` set has been dropped — the
    // bridge dispatch is now driven entirely by dynamic descriptor
    // lookup. Use an executor that has `heavy.module` registered as
    // async-hinted so the bridge classifies it correctly at call time.
    let bridge = Arc::new(AsyncTaskBridge::new(make_apcore_executor_with_async(
        "heavy.module",
    )));
    let router =
        ExecutionRouter::new(Box::new(MockExecutor), false, None).with_async_bridge(bridge);
    let (content, is_error, _) = router.handle_call("heavy.module", &json!({}), None).await;
    assert!(!is_error);
    let text = match &content[0].data {
        Value::String(s) => s.clone(),
        _ => panic!("expected string content"),
    };
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert!(
        parsed.get("task_id").is_some(),
        "bridge submit must return task_id"
    );
}

#[tokio::test]
async fn meta_tool_submit_reserved_id_is_error() {
    let bridge = Arc::new(AsyncTaskBridge::new(make_apcore_executor()));
    let router =
        ExecutionRouter::new(Box::new(MockExecutor), false, None).with_async_bridge(bridge);
    let (_content, is_error, _) = router
        .handle_call(
            "__apcore_task_submit",
            &json!({"module_id": "__apcore_something"}),
            None,
        )
        .await;
    assert!(is_error, "reserved module id must produce an error");
}

/// Regression test for [A-D-005].
///
/// `validate_tool` must propagate `requires_approval` from the
/// executor's preflight result. Pre-fix Rust hard-coded
/// `requires_approval: false` in all branches; AI agents querying
/// validate_tool to decide whether to surface the approval flow would
/// always see `false` and skip the flow even for approval-gated
/// modules.
#[tokio::test]
async fn validate_tool_propagates_requires_approval() {
    // Executor that reports requires_approval=true on preflight.
    struct ApprovalGatedExecutor;
    #[async_trait]
    impl Executor for ApprovalGatedExecutor {
        async fn call_async(
            &self,
            _module_id: &str,
            _inputs: &Value,
            _context: Option<&Value>,
            _version_hint: Option<&str>,
        ) -> Result<Value, ExecutorError> {
            Ok(json!({}))
        }
        fn validate(
            &self,
            _module_id: &str,
            _inputs: &Value,
            _context: Option<&Value>,
        ) -> Option<ValidationResult> {
            Some(ValidationResult {
                valid: true,
                errors: vec![],
                requires_approval: true,
            })
        }
    }

    let router = ExecutionRouter::new(Box::new(ApprovalGatedExecutor), false, None);
    let result = router.validate_tool("gated.module", &json!({})).await;
    assert_eq!(
        result.get("requires_approval").and_then(|v| v.as_bool()),
        Some(true),
        "validate_tool must surface executor's requires_approval flag; got: {result:?}"
    );
}

/// [B-002] Regression: cancel_call sets a token, then a tombstone for
/// unknown call_ids.
#[test]
fn cancel_call_returns_false_for_unknown_id_records_tombstone() {
    let router = ExecutionRouter::stub();
    let ok = router.cancel_call("call-unknown", Some("client abort"));
    assert!(!ok, "unknown call_id must return false");
    let guard = router.cancel_tokens.lock().unwrap();
    let tombstone = guard.get("call-unknown").expect("tombstone recorded");
    assert!(tombstone.is_cancelled(), "tombstone must be cancelled");
}

#[test]
fn cancel_call_returns_true_for_active_token() {
    let router = ExecutionRouter::stub();
    let token = std::sync::Arc::new(CancelToken::new());
    router
        .cancel_tokens
        .lock()
        .unwrap()
        .insert("call-1".to_string(), std::sync::Arc::clone(&token));
    let ok = router.cancel_call("call-1", None);
    assert!(ok, "active token must return true");
    assert!(token.is_cancelled(), "token must be cancelled");
}

// ── panic safety on the typed-context dispatch ───────────────────────────

/// An executor whose typed dispatch panics, standing in for a buggy
/// third-party implementation.
struct PanickingTypedExecutor;

#[async_trait]
impl Executor for PanickingTypedExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        Ok(json!({"untyped": true}))
    }

    async fn call_typed(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: &apcore::Context<Value>,
        _version_hint: Option<&str>,
        _want_trace: bool,
    ) -> Option<Result<(Value, Option<Value>), ExecutorError>> {
        panic!("buggy executor");
    }
}

#[tokio::test]
async fn test_typed_dispatch_panic_becomes_an_error_result() {
    // `call_typed` is the primary production dispatch, so it carries the
    // same [A-D-029] guard as `call_async`: a panicking executor must come
    // back as an `is_error` result, not take the connection down. Without
    // the guard this test unwinds instead of asserting.
    let router = ExecutionRouter::new(Box::new(PanickingTypedExecutor), false, None);
    let ctx = apcore::Context::<Value>::anonymous();
    let (content, is_error, _) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, Some(&ctx))
        .await;

    assert!(is_error, "a panicking executor must yield an error result");
    let text = content[0].data.as_str().unwrap_or_default();
    assert!(
        text.contains("executor panicked"),
        "the caller must be told the executor panicked: {text}"
    );
}

#[tokio::test]
async fn test_typed_dispatch_declining_falls_back_to_call_async() {
    // The default `call_typed` returns `None`, meaning "this executor
    // cannot take a typed context". That must fall through to the untyped
    // path rather than failing the call — it is what keeps every existing
    // Executor implementation working.
    struct DecliningExecutor;

    #[async_trait]
    impl Executor for DecliningExecutor {
        async fn call_async(
            &self,
            _module_id: &str,
            _inputs: &Value,
            _context: Option<&Value>,
            _version_hint: Option<&str>,
        ) -> Result<Value, ExecutorError> {
            Ok(json!({"untyped": true}))
        }
    }

    let router = ExecutionRouter::new(Box::new(DecliningExecutor), false, None);
    let ctx = apcore::Context::<Value>::anonymous();
    let (content, is_error, _) = router
        .handle_call_async_with_hint("mod", &json!({}), None, None, Some(&ctx))
        .await;

    assert!(
        !is_error,
        "declining a typed context must not fail the call"
    );
    let text = content[0].data.as_str().unwrap_or_default();
    assert!(
        text.contains("untyped"),
        "the untyped path must have produced the result: {text}"
    );
}

// -----------------------------------------------------------------------
// Cross-language conformance: F-038 output redaction
// -----------------------------------------------------------------------
//
// Lives here rather than under `tests/` because `redact_output` is
// private, and widening it to `pub(crate)` purely so an integration test
// could reach it would relax the production surface for a test's
// convenience. The cost is that `tests/common`'s fixture locator cannot be
// reused — a `#[cfg(test)]` item is not part of the compiled crate an
// integration test links against — so the lookup is repeated in miniature
// below.

/// Locate the shared conformance fixtures, mirroring `tests/common`.
///
/// Honours `APCORE_CONFORMANCE_FIXTURES`, then checks the shared fixtures
/// next to the crate, followed by legacy spec checkout locations.
/// The candidate fixture directories, in resolution order.
///
/// Shared by the lookup and by `conformance_search_report` so the two
/// cannot drift.
fn conformance_candidates() -> Vec<std::path::PathBuf> {
    let mut dir: std::path::PathBuf = env!("APCORE_KIT_FIXTURE_ROOT").into();
    let mut out = vec![dir.join("conformance/mcp/fixtures")];
    for _ in 0..=4 {
        out.push(dir.join("apcore-mcp").join("conformance").join("fixtures"));
        if !dir.pop() {
            break;
        }
    }
    out
}

/// Describe what the search actually saw.
///
/// A missing fixture is a hard failure in CI, so the message has to carry
/// enough to act on: whether the env override was in play, every path
/// tried, and — when a fixtures directory *was* found — what it holds
/// instead. Stating the policy without the evidence leaves a CI-only
/// failure with nothing to diagnose from.
fn conformance_search_report(name: &str) -> String {
    let mut out = String::new();
    match std::env::var("APCORE_CONFORMANCE_FIXTURES") {
        Ok(value) => {
            let verdict = if std::path::PathBuf::from(&value).is_dir() {
                "directory exists"
            } else {
                "NOT a directory - when this is set the ancestor walk is skipped entirely"
            };
            out.push_str(&format!(
                "  $APCORE_CONFORMANCE_FIXTURES = {value:?} ({verdict})\n"
            ));
        }
        Err(_) => out.push_str("  $APCORE_CONFORMANCE_FIXTURES: unset\n"),
    }
    out.push_str(&format!(
        "  fixture directories relative to {}:\n",
        env!("APCORE_KIT_FIXTURE_ROOT"),
    ));
    for candidate in conformance_candidates() {
        let status = if !candidate.is_dir() {
            "no such directory".to_string()
        } else if candidate.join(name).is_file() {
            "HAS the fixture (it should have loaded - report this)".to_string()
        } else {
            format!("directory exists but holds no {name:?}; contains [{}]", {
                let mut names: Vec<String> = std::fs::read_dir(&candidate)
                    .map(|rd| {
                        rd.filter_map(Result::ok)
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                names.sort();
                names.join(", ")
            })
        };
        out.push_str(&format!("    - {} -> {status}\n", candidate.display()));
    }
    out
}

fn conformance_fixture(name: &str) -> Option<Value> {
    let dir = match std::env::var("APCORE_CONFORMANCE_FIXTURES") {
        Ok(explicit) => {
            let candidate = std::path::PathBuf::from(explicit);
            candidate.is_dir().then_some(candidate)
        }
        Err(_) => conformance_candidates()
            .into_iter()
            .find(|candidate| candidate.is_dir()),
    };

    if let Some(dir) = dir {
        let path = dir.join(name);
        if path.is_file() {
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("fixture {} unreadable: {e}", path.display()));
            return Some(
                serde_json::from_str(&raw)
                    .unwrap_or_else(|e| panic!("fixture {} is malformed: {e}", path.display())),
            );
        }
    }

    let detail = format!(
        "conformance fixture {name:?} not found.\n{}",
        conformance_search_report(name)
    );
    assert!(
        std::env::var_os("CI").is_none(),
        "{detail}In CI this is a failure rather than a skip: the \
             cross-language conformance suite exists to catch divergence between \
             the three bridges, and skipping it silently reports success while \
             proving nothing. The checkout must include `mcp/conformance/fixtures`."
    );
    eprintln!("skipping: {detail}");
    None
}

#[test]
fn conformance_output_redaction() {
    // Pins the Rust half of a divergence the fixture records under
    // `known_gaps#upstream_key_name_heuristic`: the three upstream apcore
    // libraries disagree about masking a secret-sounding key the schema
    // never marked. Python and TypeScript were measured when that gap was
    // written; Rust's behaviour was only read off `redact_secret_prefix`.
    // This measures it, so the claim has a test behind it.
    let Some(fixture) = conformance_fixture("output_redaction.json") else {
        return;
    };
    let tool = "conformance.subject";

    for case in fixture["test_cases"].as_array().expect("test_cases") {
        let id = case["id"].as_str().expect("case id");
        let mut schemas = HashMap::new();
        schemas.insert(tool.to_string(), case["output_schema"].clone());

        let router = ExecutionRouter::stub().with_output_schemas(schemas);
        let redacted = router.redact_output(tool, &case["output"]);

        assert_eq!(
            redacted, case["expected_redacted_output"],
            "case {id}: redaction mismatch"
        );
    }
}

#[test]
fn upstream_redaction_key_name_behaviour_is_measured_not_assumed() {
    // The fixture's `known_gaps#upstream_key_name_heuristic` claims the
    // three upstream apcore libraries disagree about masking a
    // secret-sounding key that the schema never marked. Python and
    // TypeScript were measured directly. This measures Rust, so no leg of
    // that claim rests on reading the upstream source.
    //
    // Deliberately not a shared-fixture case: pinning it there would
    // declare one language's behaviour to be the correct one, and the
    // divergence has to be settled in apcore before that can be said.
    let empty = serde_json::json!({});

    let by_name = apcore::redact_sensitive(&serde_json::json!({"token": "v"}), &empty);
    let by_prefix = apcore::redact_sensitive(&serde_json::json!({"_secret_x": "v"}), &empty);
    let untouched = apcore::redact_sensitive(&serde_json::json!({"harmless": "v"}), &empty);

    assert_eq!(
        by_prefix["_secret_x"],
        apcore::REDACTED_VALUE,
        "apcore-rust masks the _secret_ prefix with no schema"
    );
    assert_eq!(
        untouched["harmless"], "v",
        "an unmarked, unsuggestive key is never masked"
    );
    assert_eq!(
        by_name["token"], "v",
        "apcore-rust does NOT mask a secret-sounding key name without a \
             schema, where apcore (Python) does. If this assertion starts \
             failing, upstream has converged and \
             output_redaction.json#known_gaps#upstream_key_name_heuristic \
             should be revisited — the fixture case narrowed for this reason \
             can then widen again."
    );
}
